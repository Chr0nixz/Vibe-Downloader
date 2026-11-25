# Test fixtures

Everything here is input for the Rust integration tests only.

- `dash/`: DASH manifests for `dash_engine.rs`.
- `tls/`: a throwaway test CA and a server certificate for `127.0.0.1`
  (valid until 2126), used by the in-process FTPS server in
  `ftp_sftp_hardening.rs`. The application trusts this CA only when a test
  installs it through the debug-only `install_test_ftps_root` hook; release
  builds never read it.
- `ssh/`: a throwaway 2048-bit RSA key in PKCS#1 and PKCS#8 PEM form, used to
  check that SFTP accepts traditional PEM private keys (`FUN-53`).

These keys protect nothing. Regenerate them with `openssl` if they ever need
to change; do not reuse them anywhere else.
