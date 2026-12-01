// SPDX-License-Identifier: Apache-2.0

package config

import (
	"fmt"
	"sort"
	"strings"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// The two SMT rows. They apply only when the node has SMT, a CPU that lists
// more than one thread in its thread_siblings_list. Without SMT they are
// skipped, never passed.
const (
	// The pod-facing line cuts each part at 300 characters and the fix is its
	// last words, so these texts stay short.
	smtWholeCoresWant = "whole cores in both sets"
	smtFullPCPUsWant  = `static + full-pcpus-only "true"`
	fullPCPUsOption   = "full-pcpus-only"
	maxCoresShown     = 2
	// maxFixLists is the longest "set X <list>; Y <list>" fix the pod line
	// carries; longer ones are given in words.
	maxFixLists = 150
)

// hasSMT reports whether any CPU shares its core with another.
func hasSMT(siblings map[int]cpuset.Set) bool {
	for _, s := range siblings {
		if s.Len() > 1 {
			return true
		}
	}
	return false
}

// smtChecks are the two SMT rows. A node without SMT gets two SKIP rows that
// say why.
func smtChecks(eff effectiveKubelet, shared cpuset.Set, siblings map[int]cpuset.Set) []Check {
	if !hasSMT(siblings) {
		reason := "no SMT: every CPU is its own core"
		if len(siblings) == 0 {
			reason = "no SMT: no CPU lists thread siblings"
		}
		return []Check{
			{Name: "smt-whole-cores", Status: Skip, Observed: reason, Expected: smtWholeCoresWant},
			{Name: "smt-full-pcpus-only", Status: Skip, Observed: reason, Expected: smtFullPCPUsWant},
		}
	}
	return []Check{wholeCoresCheck(eff.reserved, shared, siblings), fullPCPUsCheck(eff)}
}

// wholeCoresCheck fails when the shared CPUs or the kubelet's reserved CPUs
// hold only some threads of a core. A half-shared core still lets an exclusive
// pod share a core with a shared-CPU helper, which the plugin refuses (core
// layout), and a half-reserved core leaves its free thread to exclusive pods.
// Observed gives only the counts and the fix the complete sets, so the pod
// message keeps the fix; Detail (the plugin log, and explain) lists the sets
// and the split cores.
func wholeCoresCheck(reserved, shared cpuset.Set, siblings map[int]cpuset.Set) Check {
	var seen, counts, fixes, places []string
	var firstCore string
	for _, l := range []struct {
		label, where, short string
		set                 cpuset.Set
	}{
		{"sharedCpus", "plugin config", "shared", shared},
		{"reservedSystemCPUs", "kubelet config", "reserved", reserved},
	} {
		cores, whole := splitCores(l.set, siblings)
		if len(cores) == 0 {
			continue
		}
		shown := cores
		more := ""
		if len(shown) > maxCoresShown {
			shown, more = shown[:maxCoresShown], fmt.Sprintf(" +%d more", len(cores)-maxCoresShown)
		}
		seen = append(seen, fmt.Sprintf("%s %s split core(s) %s%s", l.label, l.set, strings.Join(shown, "; "), more))
		counts = append(counts, fmt.Sprintf("%s %d", l.short, len(cores)))
		fixes = append(fixes, fmt.Sprintf("%s (%s) %s", l.label, l.where, whole))
		places = append(places, fmt.Sprintf("%s (%s)", l.label, l.where))
		if firstCore == "" {
			firstCore = cores[0]
		}
	}
	if len(seen) == 0 {
		text := fmt.Sprintf("shared %s and reservedSystemCPUs %s are whole cores", shared, reserved)
		if reserved.IsEmpty() {
			text = fmt.Sprintf("shared %s is whole cores, reservedSystemCPUs is empty", shared)
		}
		return passCheck("smt-whole-cores", text, smtWholeCoresWant)
	}
	full := "set " + strings.Join(fixes, "; ")
	fix := full
	if len(full) > maxFixLists {
		// Long sets would push the rest of the pod line out: say what to do
		// and where the completed sets are.
		fix = fmt.Sprintf("make %s whole cores: add each CPU's thread siblings (first split core %s; full sets: `ergon-cpus explain`)",
			strings.Join(places, " and "), firstCore)
	}
	c := failCheck("smt-whole-cores", strings.Join(seen, "; ")+"; "+full, smtWholeCoresWant, fix)
	c.Observed = "split cores: " + strings.Join(counts, ", ")
	return c
}

// splitCores returns the cores (as thread lists) that set holds only part of,
// in CPU order, and set completed with the missing threads.
func splitCores(set cpuset.Set, siblings map[int]cpuset.Set) (cores []string, whole cpuset.Set) {
	whole = set
	seen := map[string]bool{}
	for _, c := range set.Slice() {
		sib, ok := siblings[c]
		if !ok || sib.IsSubsetOf(set) {
			continue
		}
		whole = whole.Union(sib)
		if key := sib.String(); !seen[key] {
			seen[key] = true
			cores = append(cores, key)
		}
	}
	return cores, whole
}

// fullPCPUsCheck is "the kubelet hands exclusive CPUs in whole cores": the
// static policy with the full-pcpus-only option on. Without it a one-CPU pod
// gets a single thread and the other thread of its core is left to the shared
// pool, which the plugin refuses.
//
// eff holds every source the kubelet's configuration comes from (each kubelet
// process, /configz, else the file, see effectiveSettings); the row passes
// only when all of them have the option on. Notes about other sources go in the
// detail; a pass says when its flag overrides could not be verified.
func fullPCPUsCheck(eff effectiveKubelet) Check {
	var bad *view
	var all, sources []string
	for i, v := range eff.views {
		all = append(all, fmt.Sprintf("%s: policy %q, options %s", v.source, v.policy, optionsText(v.options)))
		sources = append(sources, v.source)
		if bad == nil && !v.good() {
			bad = &eff.views[i]
		}
	}
	detail := strings.Join(append(all, eff.notes...), "; ")
	if bad == nil && eff.conflict == "" {
		v := eff.views[0]
		observed := fmt.Sprintf(`cpuManagerPolicy "static", full-pcpus-only: %q (%s)`, v.options[fullPCPUsOption], strings.Join(sources, ", "))
		if len(eff.notes) > 0 {
			observed += "; " + strings.Join(eff.notes, "; ")
		}
		return passCheck("smt-full-pcpus-only", observed, smtFullPCPUsWant)
	}
	// Observed shows only this option: the others crowd the fix out of the pod
	// message. Detail (plugin log, explain) lists them all.
	fix := `kubelet config or flags (node): static + cpuManagerPolicyOptions {full-pcpus-only: "true"}, drain, delete cpu_manager_state, restart; pod spec: whole-core CPU counts`
	var observed string
	switch {
	case eff.conflict != "":
		observed = eff.conflict
		detail += "; " + eff.conflict
		fix = "refresh /configz or remove it from the mounts, then make the kubelet's flags and file agree"
	case bad.untrusted != "":
		observed = fmt.Sprintf("the kubelet file is not the kubelet's own (%s): %s", bad.source, bad.untrusted)
		fix = mountKubeletConfig
	default:
		value := "unset"
		if opt, set := bad.options[fullPCPUsOption]; set {
			value = fmt.Sprintf("%q", opt)
		}
		observed = fmt.Sprintf("%s %s (%s)", fullPCPUsOption, value, bad.source)
		if bad.policy != "static" {
			observed = fmt.Sprintf("policy %q, %s", bad.policy, observed)
		}
	}
	c := failCheck("smt-full-pcpus-only", detail, smtFullPCPUsWant, fix)
	c.Observed = observed
	return c
}

func optionsText(opts map[string]string) string {
	if len(opts) == 0 {
		return "unset"
	}
	parts := make([]string, 0, len(opts))
	for k, v := range opts {
		parts = append(parts, k+"="+v)
	}
	sort.Strings(parts)
	return strings.Join(parts, ",")
}
