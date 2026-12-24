# Third-party code

The `p2cli` binary contains [p2f-lib](https://github.com/murilopereirame/p2f-lib)
(MIT) and, through it:

| Component | License | Source |
|---|---|---|
| mbedTLS 3.6.2 | Apache-2.0 | https://github.com/Mbed-TLS/mbedtls |
| cJSON 1.7.19 | MIT | https://github.com/DaveGamble/cJSON |
| Mozilla CA list (via certifi) | MPL-2.0 | https://github.com/certifi/python-certifi |

It also contains the Rust crates listed in `Cargo.lock`, among them clap,
console, indicatif, serde, signal-hook and toml (MIT or Apache-2.0).
