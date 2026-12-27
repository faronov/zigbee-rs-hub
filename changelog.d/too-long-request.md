### Fixes

- A request that is too long for one radio message (for example a read of many attributes at once in the ZCL console) says so, with its length, the radio's limit and what to do. Before, it failed after two attempts with "queue full or network down". It is no longer sent at all. When the radio refuses a request for another reason, the error names that reason ([#521](https://github.com/faronov/zigbee-rs-hub/issues/521)).
