//! FUN-43: entity-aware text and attribute values for quick-xml readers.
//!
//! Since quick-xml 0.38 an entity or character reference (`&amp;`, `&#38;`)
//! arrives as its own `Event::GeneralRef`, splitting the surrounding text into
//! several `Event::Text` events, and attribute values are returned still
//! escaped. A parser that keeps only the latest `Text` event, or reads raw
//! attribute bytes, truncates a URL at its first `&amp;` or sends the literal
//! `&amp;` on the wire. Manifest parsers (DASH, Metalink, WebDAV) assemble
//! element text through [`XmlText`] and read attributes through
//! [`attribute_value`].

use std::borrow::Cow;

use quick_xml::{
    escape::resolve_predefined_entity,
    events::{attributes::Attribute, BytesCData, BytesRef, BytesStart, BytesText},
    XmlVersion,
};

/// Character data of one element, assembled across the `Text`, `CData` and
/// `GeneralRef` events quick-xml splits it into.
///
/// Readers should not enable `trim_text`: it trims every fragment, so the
/// spaces around an entity (`Tom &amp; Jerry`) would be lost. [`Self::finish`]
/// trims the assembled value once instead.
#[derive(Debug, Default)]
pub(crate) struct XmlText {
    text: String,
}

impl XmlText {
    pub(crate) fn push_text(&mut self, text: &BytesText<'_>) {
        match text.decode() {
            Ok(value) => self.text.push_str(&value),
            Err(_) => self.text.push_str(&String::from_utf8_lossy(text.as_ref())),
        }
    }

    pub(crate) fn push_cdata(&mut self, cdata: &BytesCData<'_>) {
        match cdata.decode() {
            Ok(value) => self.text.push_str(&value),
            Err(_) => self.text.push_str(&String::from_utf8_lossy(cdata.as_ref())),
        }
    }

    pub(crate) fn push_reference(&mut self, reference: &BytesRef<'_>) {
        if let Ok(Some(ch)) = reference.resolve_char_ref() {
            self.text.push(ch);
            return;
        }
        let name = reference.decode().unwrap_or_else(|_| {
            String::from_utf8_lossy(reference.as_ref())
                .into_owned()
                .into()
        });
        match resolve_predefined_entity(&name) {
            Some(value) => self.text.push_str(value),
            // An undeclared entity has no replacement text (manifests carry no
            // DTD). Keeping it verbatim is closer to the author's intent than
            // silently dropping the bytes.
            None => {
                self.text.push('&');
                self.text.push_str(&name);
                self.text.push(';');
            }
        }
    }

    /// The assembled value, trimmed of surrounding whitespace.
    pub(crate) fn finish(self) -> String {
        let trimmed = self.text.trim();
        if trimmed.len() == self.text.len() {
            self.text
        } else {
            trimmed.to_string()
        }
    }
}

/// An attribute value with predefined entities and character references
/// resolved. A value quick-xml cannot normalise (an undeclared entity) is
/// returned as written.
pub(crate) fn attribute_value(attribute: &Attribute<'_>) -> String {
    attribute
        .normalized_value(XmlVersion::Implicit1_0)
        .map(Cow::into_owned)
        .unwrap_or_else(|_| String::from_utf8_lossy(attribute.value.as_ref()).into_owned())
}

/// The unescaped value of the first attribute whose local name matches
/// `name` case-insensitively (namespace prefixes are ignored).
pub(crate) fn find_attribute(event: &BytesStart<'_>, name: &str) -> Option<String> {
    event
        .attributes()
        .flatten()
        .find(|attribute| local_name(attribute.key.as_ref()).eq_ignore_ascii_case(name))
        .map(|attribute| attribute_value(&attribute))
}

fn local_name(name: &[u8]) -> Cow<'_, str> {
    let local = name
        .iter()
        .rposition(|byte| *byte == b':')
        .map_or(name, |colon| &name[colon + 1..]);
    String::from_utf8_lossy(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use quick_xml::{events::Event, Reader};

    fn element_text(xml: &str, element: &str) -> Vec<String> {
        let mut reader = Reader::from_str(xml);
        let mut values = Vec::new();
        let mut current: Option<XmlText> = None;
        loop {
            match reader.read_event().expect("well-formed fixture") {
                Event::Start(start) if start.local_name().as_ref() == element.as_bytes() => {
                    current = Some(XmlText::default());
                }
                Event::Text(text) => {
                    if let Some(buffer) = current.as_mut() {
                        buffer.push_text(&text);
                    }
                }
                Event::CData(cdata) => {
                    if let Some(buffer) = current.as_mut() {
                        buffer.push_cdata(&cdata);
                    }
                }
                Event::GeneralRef(reference) => {
                    if let Some(buffer) = current.as_mut() {
                        buffer.push_reference(&reference);
                    }
                }
                Event::End(end) if end.local_name().as_ref() == element.as_bytes() => {
                    values.push(current.take().expect("open element").finish());
                }
                Event::Eof => break,
                _ => {}
            }
        }
        values
    }

    #[test]
    fn fun43_text_is_assembled_across_entity_references() {
        let xml = "<r><u>\n  https://cdn.example/a.mp4?token=x&amp;sig=y&#38;z=&#x31;\n</u>\
                   <n>Tom &amp; Jerry</n><c><![CDATA[a&b]]>&lt;tail&gt;</c><e>&nbsp;x</e></r>";
        assert_eq!(
            element_text(xml, "u"),
            vec!["https://cdn.example/a.mp4?token=x&sig=y&z=1"]
        );
        assert_eq!(element_text(xml, "n"), vec!["Tom & Jerry"]);
        assert_eq!(element_text(xml, "c"), vec!["a&b<tail>"]);
        assert_eq!(element_text(xml, "e"), vec!["&nbsp;x"]);
    }

    #[test]
    fn fun43_attribute_values_are_unescaped() {
        let mut reader = Reader::from_str(
            r#"<SegmentTemplate media="seg-$Number$.m4s?a=1&amp;b=2&#38;c=&quot;3&quot;" x:initialization="init.mp4?k=&lt;v&gt;" odd="&custom;"/>"#,
        );
        let Event::Empty(event) = reader.read_event().expect("element") else {
            panic!("expected an empty element");
        };
        assert_eq!(
            find_attribute(&event, "media").as_deref(),
            Some(r#"seg-$Number$.m4s?a=1&b=2&c="3""#)
        );
        assert_eq!(
            find_attribute(&event, "INITIALIZATION").as_deref(),
            Some("init.mp4?k=<v>")
        );
        assert_eq!(find_attribute(&event, "odd").as_deref(), Some("&custom;"));
        assert_eq!(find_attribute(&event, "missing"), None);
    }
}
