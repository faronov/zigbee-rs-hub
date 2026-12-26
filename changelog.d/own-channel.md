### Changes

- **ESP images about 20 to 40 KB smaller**: the queues between the hub's
  threads use code of their own instead of the standard library's. No change
  in use. It leaves room for later features in the images for 4 MB flash.
