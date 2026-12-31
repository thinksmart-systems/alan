# Foreground run index

Each row records a foreground session in execution order within its task.
A completed session can have a failed test, require review or miss the
intended behavior. A failed session can leave edits for Alan to continue.
A, B and C are the CLI digests in [verification](verification.md).
Elapsed seconds include model and tool time. Sessions overlap.
The last column records selected command numbers and their exit codes.
A question mark means no exit status was observed. No such result counts
as a passing check. The command list omits file reads, edits, raw inputs,
formatting, repository inspection and prompts. Digests identify ephemeral
event streams. No inference credentials or raw transcripts are retained.

| Session | CLI | End | Calls | Seconds | SHA-256 of output | Command / exit |
| --- | --- | --- | ---: | ---: | --- | --- |
| t1 | A | failed | 0 | 1 | `22cb19c9e9241a169077a1eb1de8d66c026b4574750538b12c3ec65ccd21f201` | — |
| t1a | A | failed | 5 | 48 | `2aef2f66dde3a89433937dc2d5987f67f925e576e8d761e6e156c3a341bdab79` | — |
| t1b | A | failed | 40 | 618 | `e38974e02e818649939e51e09af975a592fd4bdb63d54dad2b6feb7bad92f21b` | — |
| t1c | A | yielded | 11 | 311 | `b1f766e515c4cac25fc18b7df29e407cceabed0144748dff88e0b26f8ffd99af` | — |
| t1d | A | failed | 13 | 379 | `5208543d44c4b5692db7bc94aeddc7c8d2037207cab9338a18c40dea6bea6679` | — |
| t1e | A | completed | 32 | 541 | `9454b01b8d884ffe1ab436b51d970d92df3beb30c93054966d70d578d05eb908` | 1/101, 2/0, 3/0, 1/101 |
| t1f | A | completed | 37 | 538 | `81804a87e780000fb60326de6c49a0753986b9eb78bf290626bb5027bfb3483f` | 1/101, 2/0, 1/101, 4/0, 3/0, 2/0 |
| t1g | A | completed | 22 | 360 | `d22a90f64481654faa11653869a4e0d3f033aaa51ae2349c69e548e719ce305c` | 5/0, 1/101, 2/0, 3/0 |
| t1h | A | completed | 20 | 282 | `314d19b00ead50431f8757505bc1d2c9868ec578963bd1ae4c3b70d8496ec617` | 1/101, 3/0, 2/0 |
| t1i | A | completed | 13 | 111 | `cc533f1c6cd6e8aeb03f7f2d68f4209a0df1f1d6dfcc7e06cd82120fa8bbb511` | 5/0, 3/0, 2/0 |
| t1j | A | completed | 17 | 172 | `795d48ac5ededa057fe99a2e6457366de155ef020d35b87e44bb45f6ebe5e7b7` | 2/0, 2/0, 3/0, 5/0 |
| t2 | A | completed | 38 | 713 | `59af5ca128828b3bf3aae637aed64867209db46c8c9100e3bcb40022dc76977d` | 2/0, 1/101, 1/101, 1/0, 2/0, 1/0, 2/0 |
| t2a | A | completed | 32 | 412 | `ba28d568ab49753d107f014fad7a47cd2af9671e549dca8da00ef8202f3c85b1` | 6/0, 1/0, 2/0, 1/0, 2/0 |
| t3 | A | completed | 38 | 861 | `d46da6971a853387ee003a74d7e8aa55d3493572ab78f37706d04fcb5014bd69` | 1/0, 2/0, 7/0 |
| t3a | A | completed | 30 | 406 | `b8eb02fae67ecc9418a0d05f47b4f581e95c37ffb2870d004454b35a22fa6881` | 1/0, 2/0, 8/101, 8/101, 8/0 |
| t4 | A | failed | 62 | 858 | `ca1245c797a7cc5b2c344340f920d21908dc5ae513fb1b44e7cf700da4df0a5d` | — |
| t4a | A | failed | 60 | 1865 | `5790b6564d3db94245877d98d711f459ccf8fb89b67e49691d594326be9a1b1e` | 9/101, 10/101, 11/0, 12/101, 13/0, 14/101, 14/0, 15/101, 16/0, 17/0, 18/0, 19/0 |
| t4b | A | failed | 57 | 555 | `272408aa4c28809710b2f93ea82696cb9845be7a4309abb568fd18b57b4e2362` | — |
| t4c | A | completed | 12 | 786 | `ee5b6c1b570e1d0d2ebf1ebcc297a2b969e9222e175a89d5375b975a97021397` | 20/0, 21/0, 22/0, 23/0, 18/0, 19/0, 24/0 |
| t4d | A | completed | 33 | 305 | `f77638a83039e112c7dd8079833e9e6a631856bc14be4bed7a61dd928726c7da` | 25/0, 26/0, 20/0, 18/0, 19/0 |
| t4e | A | completed | 50 | 469 | `7b512720049f78baa5f2201776f0b3295f5003a638f2416e8dcd209da1bd579c` | 25/101, 25/0, 26/0, 20/0, 18/0, 19/0 |
| t5 | A | completed | 40 | 648 | `6382aa2c302081b95bb89b0f9fed7bca1ab9bb8d37e030d7540a8db3ce083d78` | 1/101, 27/101, 2/0, 1/101 |
| t5a | A | completed | 38 | 770 | `3313ea2585b63b08d218a6e06e6577af11b3ef5ff326030183ba8bcade8684b6` | 28/101, 29/0, 30/0, 1/0, 2/0, 28/101 |
| t5b | A | completed | 15 | 183 | `4133f5454e9b8bda12276657ab3b5fe814654dc7383750868137513b0ea9b127` | 31/0, 32/0, 2/0 |
| buildB | A | completed | 13 | 473 | `4d3dc175f0ea3d836ab3c2ae9e38a3f72bc8b9c34d88354aa9cf9b57e45c9579` | 22/0, 3/101, 2/0, 33/0, 34/0, 35/0 |
| buildB2 | A | completed | 14 | 69 | `133e9646255c88293538c030cd2d7d71001032c19ec4de0f96a9b26247c34fc7` | 22/0, 21/0, 2/0, 33/0, 34/0, 35/0 |
| integrate4 | A | completed | 7 | 49 | `d4caace23c6248409901a7374fde11f0a1058ccab87f261c2443687b55f92b15` | — |
| devC | B | completed | 45 | 481 | `0f1e32edec80041f97399b73522c263016db5e118c5d07c08d3a2f2820f9821f` | 22/101, 22/0, 36/0, 18/0, 34/0, 35/0 |
| devC2 | B | completed | 23 | 298 | `840375dd77740bb0c9c69645606c666f220662df2476a6f5899e45bcdd5f113c` | 22/101, 22/0, 36/0, 18/0, 34/0, 35/0 |
| devC3 | B | failed | 11 | 364 | `201866de447770912c87e46c5187a0fd7b7a589f1a86b147e079b71fcde1c7bf` | — |
| devC4 | B | completed | 17 | 169 | `a4cc885cfed97d6ce657fc4625e0120862c9ce59578f44c9a2487fb9a1c03cb2` | 22/101, 22/0, 36/0, 18/0, 34/0, 35/0 |
| buildC | B | completed | 16 | 115 | `2a757bc01af987d628bec2e4e6723fb028ff6bd47112a37c68de67cfa9f6d758` | 22/0, 21/0, 2/0, 37/0, 34/0, 35/0 |
| fixNull | A | completed | 18 | 170 | `c1d12d27cf0ac4f0a384ab5f89f32c8ce8b4ca04e8a912c9661bf1c4bbf60629` | 23/101, 23/0, 18/0, 34/0, 35/0 |

## Commands

1. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command`
2. `cargo build --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --bin personal-method`
3. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --test workshop`
4. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --test workshop -- --list`
5. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --test regression legacy`
6. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --test diagnostics`
7. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui discover_work_contract_matches_real_projections`
8. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib discover_work_contract_matches_real_projections`
9. `cargo build --offline --locked -p alan-tools --features codemode`
10. `cargo build --offline --locked -p alan-tools --features codemode,alan-llm/all-providers`
11. `cargo build --offline --locked -p alan-tools -p alan-llm --features codemode,alan-llm/all-providers`
12. `cargo test --offline --locked -p alan-tools -p alan-llm --features codemode,alan-llm/all-providers --test codemode_integration pure_function_file -- --nocapture`
13. `cargo test --offline --locked -p alan-tools -p alan-llm --features codemode,alan-llm/all-providers --lib codemode::tests -- --nocapture`
14. `cargo test --offline --locked -p personal-method-command --lib shared_invoke -- --nocapture`
15. `cargo test --offline --locked -p personal-method-command --test workshop checked_javascript -- --nocapture`
16. `cargo check --offline --locked -p alan-tools -p alan-llm --features codemode,alan-llm/all-providers`
17. `cargo check --offline --locked -p personal-method-command`
18. `cargo build --offline --locked -p alan --bin alan`
19. `cargo run --offline --locked -p alan --bin alan -- --version`
20. `cargo clippy --offline --locked -p alan-tools -p alan-llm --features alan-tools/codemode,alan-llm/all-providers --lib --test codemode_integration -- -D warnings`
21. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --lib`
22. `cargo test --offline --locked -p alan-llm -p alan-tools --features alan-llm/all-providers,alan-tools/codemode --lib check_command`
23. `cargo test --offline --locked -p alan-llm -p alan-tools --features alan-llm/all-providers,alan-tools/codemode --lib codemode::tests`
24. `cargo run --offline --locked -p alan --bin alan -- about`
25. `cargo test --offline --locked -p alan-tools -p alan-llm --features alan-tools/codemode,alan-llm/all-providers --test codemode_integration pure_file_mode_requires`
26. `cargo test --offline --locked -p alan-tools -p alan-llm --features alan-tools/codemode,alan-llm/all-providers --test codemode_integration interrupted_pure_file`
27. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib migrat`
28. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib migration`
29. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib field_migration_checks_records`
30. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib migrate::tests`
31. `cargo clippy --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p personal-method-command --all-targets -- -D warnings`
32. `cargo test --offline --locked --manifest-path apps/alan-gui/Cargo.toml -p alan-gui --lib method::program::migrate::tests`
33. `cargo build --offline --locked -p alan --bin alan --config 'env.ALAN_BUILD_COMMIT="df545012881d0e0d2e255e7ad0041b5f7bcd31d4"'`
34. `target/debug/alan --version`
35. `target/debug/alan about`
36. `cargo clippy --offline --locked -p alan-tools -p alan-llm --features alan-tools/codemode,alan-llm/all-providers --lib --tests -- -D warnings`
37. `cargo build --offline --locked -p alan --bin alan --config 'env.ALAN_BUILD_COMMIT="1e71855960d6a9a52fba97bac19a0e63fc3a8196"'`
