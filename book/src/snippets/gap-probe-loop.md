```rust,ignore
{{#include ../../../k8s/nri-shared-cpus/lab/gapprobe/src/main.rs:spin_loop}}
```
*(From [`gapprobe`](https://github.com/mimran1980/ergon/blob/main/k8s/nri-shared-cpus/lab/gapprobe/src/main.rs).)*

Read **max cause** as an interpretation of the largest gap. A switch means
the scheduler ran another thread. An IPI is an interrupt from another CPU.
LRU means least recently used. A drain moves queued pages to the kernel's
page lists. With no guest event counted, the probe cannot distinguish
hardware from the hypervisor. A zero drop count means the gap log kept
up. It says nothing about delivery of network traffic.
