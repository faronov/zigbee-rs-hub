### Changes

- **The images for 4 MB flash are about 96 KB smaller** (`tbr-hub-4mb`, `tbr-hub-4mb-opi`) and do exactly what they did: calls in the Rust code take the short form where the distance allows, and every build compares the result with the compiler's code ([docs/short-calls.md](docs/short-calls.md)).
