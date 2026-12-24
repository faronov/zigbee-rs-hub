### Changes

- **ESP images about 30 KB smaller**: the small maps left in the engine, the
  catalog and the EZSP backend are kept as sorted vectors, as the hub's other
  maps are. What the hub stores, sends and lists is the same, in the same
  order ([docs/coordinator-profiles.md](docs/coordinator-profiles.md)).
- **S3-MG21 images**: mbedTLS's unused ARIA and outgoing IP fragmentation are
  left out as well ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.md#size)).
