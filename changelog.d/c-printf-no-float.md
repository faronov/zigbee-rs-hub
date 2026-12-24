### Changes

- **ESP32 and ESP32-S3 images about 16 KB smaller**: ESP-IDF linked the C library's
  floating-point printf and scanf into every image, and nothing used them.
  This puts the S3-MG21 images back under their size limit
  ([docs/architecture.md](docs/architecture.md)).
