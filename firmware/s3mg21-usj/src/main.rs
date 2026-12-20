//! zigbee-rs-hub for the Egony S3-MG21 coordinator on a V5LAN rev1.1S
//! carrier (`docs/egony-s3-mg21.md`), which has no CH340C: `zrh-s3-mg21`
//! (`firmware/s3mg21`) built with ESP-IDF's console on the S3's
//! USB-Serial-JTAG, the Super Mini's USB-C. Field-reported board profile
//! (`hub_core::profile::S3_MG21_USJ`).

fn main() {
    zrh_gateway::run(&hub_core::profile::S3_MG21_USJ);
}
