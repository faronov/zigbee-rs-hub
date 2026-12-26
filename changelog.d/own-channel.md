### Changes

- **ESP images about 15 to 45 KB smaller**: the queues between the hub's
  threads use code of their own instead of the standard library's. No change
  in use. It leaves room for later features in the images for 4 MB flash.
