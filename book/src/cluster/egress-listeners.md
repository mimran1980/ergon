# Egress listeners

Egress means replies and events from the cluster. Use the default listener for
delivery on each poll. Use controlled polling when you need to stop a batch or
retry a fragment. The callback table shows which methods you must implement and
when to replace a default.

{{#include ../../../cluster/README.md:egress}}

## The loop

From the [cluster tutorial](../samples/cluster-tutorial.md), which runs it
against a cluster, and against one whose leader dies without an answer:

```rust,no_run
{{#include ../../../samples/cluster-tutorial/src/lib.rs:loop}}
```
