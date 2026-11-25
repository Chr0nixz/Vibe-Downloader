//! SEC-21 / SEC-20: screen torrent trackers before librqbit sees them.
//!
//! librqbit announces to every tracker in a magnet's `tr=` list or a
//! `.torrent`'s announce list with its own HTTP client, which has no SSRF
//! guard and follows redirects, and with a UDP socket that never uses the
//! SOCKS5 proxy. `magnet:?xt=…&tr=http://169.254.169.254/x` would make it
//! request the metadata address. Trackers are therefore checked against the
//! task `NetworkPolicy` here, and the source is rewritten to list only the
//! trackers that passed.
//!
//! Remaining boundary: the check happens once, before the add. librqbit
//! resolves the host again on every announce and follows HTTP redirects, so
//! DNS rebinding or a redirect from an allowed public tracker is not covered.

use std::collections::HashSet;

use reqwest::Url;

use crate::download::network_policy::NetworkPolicy;

/// The task network policy refused the tracker's address.
pub(super) const TRACKER_BLOCKED_BY_POLICY: &str = "network_policy_blocked";
/// UDP trackers bypass the SOCKS5 proxy, so they are skipped while one is set.
pub(super) const TRACKER_UDP_WITH_PROXY: &str = "proxy_udp_unsupported";
/// Not an `http`, `https` or `udp` URL librqbit could use.
pub(super) const TRACKER_UNSUPPORTED: &str = "tracker_unsupported";

/// Depth limit for the bencode walk; real torrents nest a few levels.
const MAX_BENCODE_DEPTH: usize = 64;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ScreenedTrackers {
    pub allowed: Vec<String>,
    pub blocked: Vec<(String, &'static str)>,
}

/// Check each tracker against the task policy.
///
/// Without a proxy the host is resolved and every address must pass the
/// policy (`NetworkPolicy::resolve`). Through a SOCKS5 proxy the proxy
/// resolves names, so only literal addresses and `localhost` are judged
/// (`assert_literal`), as for other proxied requests; UDP trackers are
/// skipped because librqbit sends them outside the proxy.
pub(super) async fn screen_trackers(
    trackers: Vec<String>,
    policy: &NetworkPolicy,
    proxied: bool,
) -> ScreenedTrackers {
    let mut seen = HashSet::new();
    let unique = trackers
        .into_iter()
        .map(|tracker| tracker.trim().to_string())
        .filter(|tracker| !tracker.is_empty() && seen.insert(tracker.clone()))
        .collect::<Vec<_>>();
    let verdicts = futures_util::future::join_all(
        unique
            .iter()
            .map(|tracker| tracker_verdict(tracker, policy, proxied)),
    )
    .await;
    let mut screened = ScreenedTrackers::default();
    for (tracker, verdict) in unique.into_iter().zip(verdicts) {
        match verdict {
            Ok(()) => screened.allowed.push(tracker),
            Err(reason) => screened.blocked.push((tracker, reason)),
        }
    }
    screened
}

async fn tracker_verdict(
    tracker: &str,
    policy: &NetworkPolicy,
    proxied: bool,
) -> Result<(), &'static str> {
    let url = Url::parse(tracker).map_err(|_| TRACKER_UNSUPPORTED)?;
    match url.scheme() {
        "http" | "https" => {}
        "udp" if proxied => return Err(TRACKER_UDP_WITH_PROXY),
        "udp" => {}
        _ => return Err(TRACKER_UNSUPPORTED),
    }
    let verdict = if proxied {
        policy.assert_literal(&url)
    } else {
        // A lookup failure also drops the tracker for this run: there is no
        // address to check, and librqbit would resolve it again unchecked.
        policy.resolve(&url).await.map(|_| ())
    };
    verdict.map_err(|_| TRACKER_BLOCKED_BY_POLICY)
}

/// Rewrite a magnet link so its `tr=` parameters are exactly `allowed`
/// (compared after percent-decoding, as librqbit reads them). The link is
/// returned unchanged when nothing was removed.
pub(super) fn magnet_with_trackers(magnet: &str, allowed: &[String]) -> Result<String, String> {
    let mut url =
        Url::parse(magnet.trim()).map_err(|_| "The magnet link is invalid.".to_string())?;
    let allowed = allowed.iter().map(String::as_str).collect::<HashSet<_>>();
    let pairs = url
        .query_pairs()
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    if pairs
        .iter()
        .all(|(key, value)| key != "tr" || allowed.contains(value.trim()))
    {
        return Ok(magnet.trim().to_string());
    }
    url.query_pairs_mut().clear().extend_pairs(
        pairs
            .iter()
            .filter(|(key, value)| key != "tr" || allowed.contains(value.trim())),
    );
    Ok(url.to_string())
}

/// Replace a `.torrent`'s `announce` and `announce-list` with `allowed`.
///
/// Only the top-level dictionary is rebuilt; every other value, the `info`
/// dictionary included, is copied byte for byte, so the info hash does not
/// change. The bytes are returned unchanged when every announced tracker is
/// allowed.
pub(super) fn torrent_with_trackers(
    bytes: &[u8],
    announced: &[String],
    allowed: &[String],
) -> Result<Vec<u8>, String> {
    if announced.iter().all(|tracker| allowed.contains(tracker)) {
        return Ok(bytes.to_vec());
    }
    let invalid = || "The torrent file is invalid.".to_string();
    if bytes.first() != Some(&b'd') {
        return Err(invalid());
    }
    let mut entries = Vec::new();
    let mut position = 1;
    while bytes.get(position) != Some(&b'e') {
        let key_end = skip_value(bytes, position, 0).ok_or_else(invalid)?;
        let key = string_payload(&bytes[position..key_end]).ok_or_else(invalid)?;
        let value_end = skip_value(bytes, key_end, 0).ok_or_else(invalid)?;
        if key != b"announce" && key != b"announce-list" {
            entries.push((key.to_vec(), bytes[position..value_end].to_vec()));
        }
        position = value_end;
    }
    if let Some(first) = allowed.first() {
        let mut announce = encode_string(b"announce");
        announce.extend(encode_string(first.as_bytes()));
        entries.push((b"announce".to_vec(), announce));
        let mut list = encode_string(b"announce-list");
        list.push(b'l');
        for tracker in allowed {
            list.push(b'l');
            list.extend(encode_string(tracker.as_bytes()));
            list.push(b'e');
        }
        list.push(b'e');
        entries.push((b"announce-list".to_vec(), list));
    }
    // Bencode dictionaries are sorted by raw key bytes.
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut out = Vec::with_capacity(bytes.len());
    out.push(b'd');
    for (_, entry) in entries {
        out.extend(entry);
    }
    out.push(b'e');
    // Anything after the top-level dictionary is kept as it was.
    out.extend_from_slice(&bytes[position + 1..]);
    Ok(out)
}

fn encode_string(value: &[u8]) -> Vec<u8> {
    let mut out = format!("{}:", value.len()).into_bytes();
    out.extend_from_slice(value);
    out
}

/// The payload of an encoded bencode string (`4:spam` → `spam`).
fn string_payload(encoded: &[u8]) -> Option<&[u8]> {
    let colon = encoded.iter().position(|byte| *byte == b':')?;
    Some(&encoded[colon + 1..])
}

/// End offset of the bencode value starting at `position`.
fn skip_value(bytes: &[u8], position: usize, depth: usize) -> Option<usize> {
    if depth > MAX_BENCODE_DEPTH {
        return None;
    }
    match *bytes.get(position)? {
        b'i' => {
            let end = bytes[position..].iter().position(|byte| *byte == b'e')?;
            Some(position + end + 1)
        }
        b'l' | b'd' => {
            let is_dict = bytes[position] == b'd';
            let mut cursor = position + 1;
            while *bytes.get(cursor)? != b'e' {
                if is_dict {
                    if !bytes.get(cursor)?.is_ascii_digit() {
                        return None;
                    }
                    cursor = skip_value(bytes, cursor, depth + 1)?;
                }
                cursor = skip_value(bytes, cursor, depth + 1)?;
            }
            Some(cursor + 1)
        }
        b'0'..=b'9' => {
            let colon = bytes[position..].iter().position(|byte| *byte == b':')?;
            let length = std::str::from_utf8(&bytes[position..position + colon])
                .ok()?
                .parse::<usize>()
                .ok()?;
            let end = position.checked_add(colon + 1)?.checked_add(length)?;
            (end <= bytes.len()).then_some(end)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real task policy: unlike `NetworkPolicy::default()` it ignores the
    /// in-process test bypass other unit tests install for loopback servers.
    fn policy() -> NetworkPolicy {
        NetworkPolicy::public(
            crate::download::network_policy::TaskSource::Manual,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        )
    }

    #[tokio::test]
    async fn sec21_metadata_private_and_link_local_trackers_are_dropped() {
        let screened = screen_trackers(
            vec![
                "http://169.254.169.254/latest/meta-data".to_string(),
                "http://10.0.0.5:6969/announce".to_string(),
                "udp://[fe80::1]:6969/announce".to_string(),
                "http://localhost:8080/announce".to_string(),
                "http://93.184.215.14/announce".to_string(),
                "http://93.184.215.14/announce".to_string(),
                "wss://tracker.example/announce".to_string(),
            ],
            &policy(),
            false,
        )
        .await;
        assert_eq!(screened.allowed, ["http://93.184.215.14/announce"]);
        let reasons = screened
            .blocked
            .iter()
            .map(|(_, reason)| *reason)
            .collect::<Vec<_>>();
        assert_eq!(
            reasons,
            [
                TRACKER_BLOCKED_BY_POLICY,
                TRACKER_BLOCKED_BY_POLICY,
                TRACKER_BLOCKED_BY_POLICY,
                TRACKER_BLOCKED_BY_POLICY,
                TRACKER_UNSUPPORTED,
            ]
        );
    }

    #[tokio::test]
    async fn sec20_udp_trackers_are_skipped_behind_a_socks5_proxy() {
        let screened = screen_trackers(
            vec![
                "udp://93.184.215.14:6969/announce".to_string(),
                "https://93.184.215.14/announce".to_string(),
                "http://169.254.169.254/x".to_string(),
            ],
            &policy(),
            true,
        )
        .await;
        assert_eq!(screened.allowed, ["https://93.184.215.14/announce"]);
        assert_eq!(
            screened.blocked,
            [
                (
                    "udp://93.184.215.14:6969/announce".to_string(),
                    TRACKER_UDP_WITH_PROXY
                ),
                (
                    "http://169.254.169.254/x".to_string(),
                    TRACKER_BLOCKED_BY_POLICY
                ),
            ]
        );
    }

    #[test]
    fn sec21_magnet_keeps_only_allowed_trackers() {
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Some%20Name&tr=http%3A%2F%2F169.254.169.254%2Fx&tr=http%3A%2F%2F93.184.215.14%2Fannounce";
        let rewritten =
            magnet_with_trackers(magnet, &["http://93.184.215.14/announce".to_string()]).unwrap();
        let parsed = librqbit::Magnet::parse(&rewritten).unwrap();
        assert_eq!(parsed.trackers, ["http://93.184.215.14/announce"]);
        assert_eq!(parsed.name.as_deref(), Some("Some Name"));
        assert_eq!(
            parsed.as_id20(),
            librqbit::Magnet::parse(magnet).unwrap().as_id20()
        );
        // Nothing removed: the link is passed through untouched.
        let all = [
            "http://169.254.169.254/x".to_string(),
            "http://93.184.215.14/announce".to_string(),
        ];
        assert_eq!(magnet_with_trackers(magnet, &all).unwrap(), magnet);
    }

    #[test]
    fn sec21_torrent_announce_list_is_rewritten_without_touching_info() {
        let torrent = b"d8:announce24:http://169.254.169.254/x13:announce-listll24:http://169.254.169.254/xel29:http://93.184.215.14/announceee7:comment2:hi4:infod6:lengthi1e4:name3:foo12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee";
        let before = librqbit::torrent_from_bytes(torrent).unwrap();
        let announced = before
            .iter_announce()
            .map(|url| String::from_utf8_lossy(url.as_ref()).into_owned())
            .collect::<Vec<_>>();
        let rewritten = torrent_with_trackers(
            torrent,
            &announced,
            &["http://93.184.215.14/announce".to_string()],
        )
        .unwrap();
        let after = librqbit::torrent_from_bytes(&rewritten).unwrap();
        assert_eq!(after.info_hash, before.info_hash);
        let trackers = after
            .iter_announce()
            .map(|url| String::from_utf8_lossy(url.as_ref()).into_owned())
            .collect::<HashSet<_>>();
        assert_eq!(
            trackers,
            HashSet::from(["http://93.184.215.14/announce".to_string()])
        );
        assert!(rewritten.windows(9).any(|window| window == b"7:comment"));

        // Every tracker blocked: both keys disappear.
        let none = torrent_with_trackers(torrent, &announced, &[]).unwrap();
        assert_eq!(
            librqbit::torrent_from_bytes(&none)
                .unwrap()
                .iter_announce()
                .count(),
            0
        );
    }

    #[test]
    fn malformed_or_deeply_nested_bencode_is_rejected() {
        let announced = ["http://a.example/".to_string()];
        assert!(torrent_with_trackers(b"d8:announce", &announced, &[]).is_err());
        let mut deep = b"d1:x".to_vec();
        deep.extend(std::iter::repeat_n(b'l', 200));
        deep.extend(std::iter::repeat_n(b'e', 200));
        deep.push(b'e');
        assert!(torrent_with_trackers(&deep, &announced, &[]).is_err());
    }
}
