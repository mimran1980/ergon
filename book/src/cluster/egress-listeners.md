# Egress listeners

{{#include ../../../cluster/README.md:egress}}

## The loop

From the [cluster tutorial](../samples/cluster-tutorial.md), which runs it
against a cluster, and against one whose leader dies without an answer:

```rust,no_run
{{#include ../../../samples/cluster-tutorial/src/lib.rs:loop}}
```
