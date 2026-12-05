#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# `docker` as kind sees it in e2e.sh. kind has no option for the node
# container's cgroup parent, and step 4 needs the node under a cgroup of its own.
[ "$1" = run ] || exec /usr/local/bin/docker "$@"
shift
exec /usr/local/bin/docker run --cgroup-parent="$ERGON_CGROUP_PARENT" "$@"
