//! The TLS roots the hub's own downloads trust, pinned instead of a
//! certificate bundle (`certs/README.md`): GitHub's hosts (release download
//! URLs and their asset hosts) and GitHub Pages (the definitions catalog's
//! mirror). The updater's online install and the hubs' catalog download
//! load them into their TLS client (on the ESP hubs esp-tls's global CA
//! store, `zrh_espupdate::https::set_roots`).

/// The roots, DER.
pub const GITHUB: &[&[u8]] = &[
    include_bytes!("../certs/usertrust-ecc.der"),
    include_bytes!("../certs/sectigo-e46.der"),
    include_bytes!("../certs/usertrust-rsa.der"),
    include_bytes!("../certs/sectigo-r46.der"),
    include_bytes!("../certs/isrg-root-x1.der"),
    include_bytes!("../certs/isrg-root-x2.der"),
    // Let's Encrypt's next generation (2025; GitHub Pages chains to YR):
    // a chain change must not break hubs and updaters in the field.
    include_bytes!("../certs/isrg-root-yr.der"),
    include_bytes!("../certs/isrg-root-ye.der"),
    include_bytes!("../certs/digicert-g2.der"),
];
