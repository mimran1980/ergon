// SPDX-License-Identifier: Apache-2.0

package config

import (
	"errors"
	"fmt"
	"io"
	"io/fs"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"syscall"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// The SMT rows need what the kubelet really runs with. The sources: the
// running kubelet's own argv (read from the host proc: already expanded, so no
// shell or systemd text is parsed), /configz when mounted (a static copy that
// may be stale, so it never outranks the live argv: a disagreement fails), and
// the kubelet file with its drop-ins. Every kubelet process found is
// evaluated, and the row fails if any of them has the option off.

// maxProcEntries bounds how many /proc entries are looked at (a variable so a
// test can lower it).
var maxProcEntries = 1 << 18

const (
	// procBatch is how many directory entries are read at a time.
	procBatch = 1024
	// maxCmdline bounds the cmdline that is read in full; peekCmdline is how
	// much of it decides whether a process is a kubelet at all.
	maxCmdline  = 1 << 20
	peekCmdline = 512

	mountKubeletConfig = "mount the kubelet's own config: chart hostContract.kubeletConfig.path and " +
		"hostContract.kubeletConfigDir (enabled, with the paths in the kubelet argv)"
	procOrConfigz = "mount the host proc (chart hostContract.proc.enabled) or the configz copy (chart hostContract.kubeletConfigZ.enabled)"
)

// kubeletArgv is what one kubelet process's command line sets of the flags
// this check reads.
type kubeletArgv struct {
	pid         int
	policy      string
	policySet   bool
	reserved    string
	reservedSet bool
	options     map[string]string
	optionsSet  bool
	cfg, dir    string
	cfgSet      bool
	dirSet      bool
	// node is a node's kubelet, not another program whose name starts so.
	node bool
}

// kubeletProcs is what the proc tree shows of kubelets.
type kubeletProcs struct {
	visible bool
	procs   []*kubeletArgv // by pid
	notes   []string       // what could not be read: each may hide a kubelet's flags
}

// findKubeletProcs reads the proc tree in batches, up to maxProcEntries
// entries. A process is a kubelet when argv[0]'s base name starts with
// "kubelet" (a wrapper, a versioned binary) or its second word is "kubelet"
// (hyperkube kubelet). Entries with an empty cmdline (zombies, kernel threads)
// and processes that exit during the scan are skipped. Anything else that
// cannot be read, or a scan that stops short, is noted.
func findKubeletProcs(procRoot string) kubeletProcs {
	var out kubeletProcs
	d, err := os.Open(procRoot)
	if err != nil {
		out.notes = append(out.notes, fmt.Sprintf("the host proc cannot be opened: %v", err))
		return out
	}
	defer d.Close()
	out.visible = true
	// One note for all unreadable cmdlines: there can be one per process.
	unread, firstPid := 0, 0
	var firstErr error
	failed := func(pid int, err error) {
		// ENOENT and ESRCH: the process has exited.
		if errors.Is(err, fs.ErrNotExist) || errors.Is(err, syscall.ESRCH) {
			return
		}
		if unread == 0 {
			firstPid, firstErr = pid, err
		}
		unread++
	}
	for seen := 0; err == nil && seen < maxProcEntries; {
		var names []string
		names, err = d.Readdirnames(min(procBatch, maxProcEntries-seen))
		for _, name := range names {
			seen++
			pid, aerr := strconv.Atoi(name)
			if aerr != nil {
				continue
			}
			cmdline := filepath.Join(procRoot, name, "cmdline")
			peek, perr := readPrefix(cmdline, peekCmdline)
			if perr != nil {
				failed(pid, perr)
				continue
			}
			if len(peek) == 0 || !looksLikeKubelet(string(peek)) {
				continue
			}
			data, over, rerr := readCapped(cmdline, maxCmdline)
			switch {
			case rerr != nil:
				failed(pid, rerr)
				continue
			case len(data) == 0 && !over:
				continue // emptied meanwhile
			case over:
				out.notes = append(out.notes, fmt.Sprintf("the cmdline of kubelet pid %d is longer than %d bytes", pid, maxCmdline))
				continue
			}
			words := strings.Split(string(data), "\x00")
			if words[len(words)-1] == "" { // the terminator, not an empty word
				words = words[:len(words)-1]
			}
			a, perr := parseKubeletArgv(pid, words)
			if perr != nil {
				out.notes = append(out.notes, fmt.Sprintf("kubelet pid %d: %v", pid, perr))
				continue
			}
			out.procs = append(out.procs, a)
		}
	}
	switch {
	case err == nil:
		out.notes = append(out.notes, fmt.Sprintf("the host proc was not read to the end: more than %d entries", maxProcEntries))
	case !errors.Is(err, io.EOF):
		out.notes = append(out.notes, fmt.Sprintf("the host proc was not read to the end: %v", err))
	}
	if unread > 0 {
		out.notes = append(out.notes, fmt.Sprintf("%d process cmdlines cannot be read, first pid %d: %v", unread, firstPid, firstErr))
	}
	sort.Slice(out.procs, func(i, j int) bool { return out.procs[i].pid < out.procs[j].pid })
	return out
}

func looksLikeKubelet(peek string) bool {
	parts := strings.SplitN(peek, "\x00", 3)
	if strings.HasPrefix(filepath.Base(parts[0]), "kubelet") {
		return true
	}
	return len(parts) > 1 && parts[1] == "kubelet"
}

// readPrefix reads at most n bytes of a file.
func readPrefix(path string, n int64) ([]byte, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	return io.ReadAll(io.LimitReader(f, n))
}

// readCapped reads at most max bytes of a file and says whether there was more.
func readCapped(path string, max int64) (data []byte, over bool, err error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, false, err
	}
	defer f.Close()
	data, err = io.ReadAll(io.LimitReader(f, max+1))
	if int64(len(data)) > max {
		return nil, true, err
	}
	return data, false, err
}

// parseKubeletArgv reads the checked flags as pflag does: --flag=value, or
// --flag value for a flag that takes a value, the value being the next word
// even when it is empty. The option flag is the kubelet's map flag without
// comma splitting (cliflag.NewMapStringStringNoSplit, kubelet 1.33 to 1.36,
// cmd/kubelet/app/options/options.go): one key=value per use, and its first
// use replaces the option map of the configuration.
func parseKubeletArgv(pid int, words []string) (*kubeletArgv, error) {
	a := &kubeletArgv{pid: pid}
	for i := 1; i < len(words); i++ {
		if words[i] == "--" {
			break
		}
		key, val, has := strings.Cut(words[i], "=")
		switch key {
		case "--cpu-manager-policy", "--reserved-cpus", "--cpu-manager-policy-options", "--config", "--config-dir":
		default:
			continue
		}
		if !has {
			if i+1 >= len(words) {
				return nil, fmt.Errorf("%s has no value", key)
			}
			i++
			val = words[i]
		}
		switch key {
		case "--cpu-manager-policy":
			a.policy, a.policySet = val, true
		case "--reserved-cpus":
			a.reserved, a.reservedSet = val, true
		case "--config":
			a.cfg, a.cfgSet = val, true
		case "--config-dir":
			a.dir, a.dirSet = val, true
		default:
			k, v, found := strings.Cut(val, "=")
			if !found {
				return nil, fmt.Errorf("%s: malformed pair %q, want key=value", key, val)
			}
			if a.options == nil {
				a.options = map[string]string{}
			}
			a.optionsSet = true
			a.options[strings.TrimSpace(k)] = strings.TrimSpace(v)
		}
	}
	a.node = a.cfgSet || a.dirSet || len(words) > 0 && filepath.Base(words[0]) == "kubelet" ||
		len(words) > 1 && words[1] == "kubelet"
	return a, nil
}

// view is what one source says the kubelet runs with. untrusted says why the
// kubelet file cannot stand in for the process's own configuration.
type view struct {
	source    string
	policy    string
	options   map[string]string
	untrusted string
}

func (v view) good() bool {
	opt, set := v.options[fullPCPUsOption]
	on, parsed := parseKubeletBool(opt)
	return v.untrusted == "" && v.policy == "static" && set && parsed && on
}

// effectiveKubelet is what the kubelet runs with, for the SMT rows and, on an
// SMT node, for the rows that compare the kubelet's configuration.
type effectiveKubelet struct {
	// views are every source that has to hold: each kubelet process, and
	// /configz when mounted. One view is the file alone.
	views []view
	// conflict is set when live argv and the /configz copy disagree.
	conflict string
	// body is the kubelet file overlaid with the first kubelet process's
	// flags, and reserved is argvReserved's set: what the other rows check.
	body     kubeletBody
	reserved cpuset.Set
	// notes are information for explain and the plugin log, never a refusal
	// by themselves.
	notes []string
}

// effectiveSettings merges the sources (see the top of this file).
func effectiveSettings(src Sources, found kubeletProcs, file kubeletBody) effectiveKubelet {
	e := effectiveKubelet{body: file}
	e.notes = append(e.notes, found.notes...)

	var z *kubeletBody
	if src.ConfigZ != "" {
		if zb, err := readKubeletFile(src.ConfigZ); err == nil {
			z = &zb
		}
	}
	for i, p := range found.procs {
		v := view{policy: file.CPUManagerPolicy, options: file.CPUManagerPolicyOptions}
		if p.policySet {
			v.policy = p.policy
		}
		if p.optionsSet {
			v.options, v.source = p.options, fmt.Sprintf("kubelet argv pid %d", p.pid)
		} else {
			v.source = fmt.Sprintf("kubelet file, kubelet pid %d", p.pid)
			v.untrusted = fileUntrusted(src, p)
			if v.untrusted == "" {
				e.notes = append(e.notes, fmt.Sprintf("the kubelet argv (pid %d) has no --cpu-manager-policy-options, so the file's options stand", p.pid))
			}
			if v.untrusted == "" && p.cfgSet && src.KubeletConfigHostPath == "" {
				e.notes = append(e.notes, fmt.Sprintf("the kubelet's --config is %s: pass --kubelet-config-host-path to verify it is the mounted file", p.cfg))
			}
		}
		e.views = append(e.views, v)
		if i == 0 {
			e.overlay(p)
		}
	}
	if len(found.procs) > 1 {
		e.notes = append(e.notes, disagreeing(e.views)...)
	}
	if z != nil {
		zv := view{source: "kubelet configz", policy: z.CPUManagerPolicy, options: z.CPUManagerPolicyOptions}
		for _, v := range e.views {
			if optionOn(v.options[fullPCPUsOption]) != optionOn(zv.options[fullPCPUsOption]) {
				e.conflict = fmt.Sprintf("%s has %s %q, %s %q: the argv is live, the copy may be stale: refresh /configz or remove it from the mounts",
					v.source, fullPCPUsOption, v.options[fullPCPUsOption], zv.source, zv.options[fullPCPUsOption])
				break
			}
		}
		if len(found.procs) == 0 {
			e.notes = append(e.notes, disagreements(zv.options, file.CPUManagerPolicyOptions, "the kubelet file")...)
		}
		e.views = append(e.views, zv)
	}
	if len(e.views) == 0 {
		reason := "no kubelet process found in the host proc"
		if !found.visible {
			reason = "the host proc is not readable"
		}
		if len(found.notes) > 0 {
			reason += " (" + strings.Join(found.notes, "; ") + ")"
		}
		e.notes = append(e.notes, "flag overrides unverifiable: "+reason+" and no configz is mounted; "+procOrConfigz)
		e.views = []view{{source: "kubelet file", policy: file.CPUManagerPolicy, options: file.CPUManagerPolicyOptions}}
	}
	return e
}

// argvReserved is the reserved set the running kubelets use, SMT or not: a
// --reserved-cpus flag overrides the file, and a node kubelet without one uses
// the file. Of several sets, the first that does not hold shared is returned.
// unknown says why the set cannot be told.
func argvReserved(src Sources, found kubeletProcs, file, shared cpuset.Set) (cpuset.Set, []string) {
	unknown := append([]string(nil), found.notes...)
	var sets []cpuset.Set
	for _, p := range found.procs {
		switch {
		case p.reservedSet:
			set, err := parseMaybeCPUList(p.reserved)
			if err != nil {
				unknown = append(unknown, fmt.Sprintf("kubelet pid %d has --reserved-cpus %q: %v", p.pid, p.reserved, err))
				continue
			}
			sets = append(sets, set)
		case p.node:
			if why := fileUntrusted(src, p); why != "" {
				unknown = append(unknown, why)
			}
			sets = append(sets, file)
		}
	}
	for _, set := range sets {
		if !shared.IsSubsetOf(set) {
			return set, unknown
		}
	}
	if len(sets) == 0 {
		return file, unknown
	}
	return sets[0], unknown
}

// overlay applies one kubelet process's flags over the file.
func (e *effectiveKubelet) overlay(p *kubeletArgv) {
	if p.policySet {
		e.body.CPUManagerPolicy = p.policy
	}
	if p.optionsSet {
		e.body.CPUManagerPolicyOptions = p.options
	}
}

// fileUntrusted says why the mounted kubelet file cannot be the process's own
// configuration: the kubelet's --config or --config-dir names other files
// than the mounted ones. The host paths are compared when they are known.
func fileUntrusted(src Sources, p *kubeletArgv) string {
	if p.dirSet && src.KubeletConfigDir == "" {
		return fmt.Sprintf("the kubelet runs with --config-dir %s, which is not mounted", p.dir)
	}
	if src.KubeletConfigHostPath != "" && (!p.cfgSet || filepath.Clean(p.cfg) != filepath.Clean(src.KubeletConfigHostPath)) {
		return fmt.Sprintf("the kubelet's --config is %q, the mounted file is %s", p.cfg, src.KubeletConfigHostPath)
	}
	if p.dirSet && src.KubeletConfigDirHostPath != "" && filepath.Clean(p.dir) != filepath.Clean(src.KubeletConfigDirHostPath) {
		return fmt.Sprintf("the kubelet's --config-dir is %q, the mounted directory is %s", p.dir, src.KubeletConfigDirHostPath)
	}
	return ""
}

// disagreeing says when kubelet processes differ on full-pcpus-only.
func disagreeing(views []view) []string {
	for _, v := range views[1:] {
		if optionOn(v.options[fullPCPUsOption]) != optionOn(views[0].options[fullPCPUsOption]) {
			return []string{fmt.Sprintf("kubelet processes disagree on %s: %s has %q, %s has %q",
				fullPCPUsOption, views[0].source, views[0].options[fullPCPUsOption], v.source, v.options[fullPCPUsOption])}
		}
	}
	return nil
}

// disagreements says when full-pcpus-only differs between what the kubelet
// runs with and another source.
func disagreements(running, other map[string]string, name string) []string {
	if optionOn(running[fullPCPUsOption]) == optionOn(other[fullPCPUsOption]) {
		return nil
	}
	return []string{fmt.Sprintf("%s has %s %q, the running kubelet %q: the running kubelet wins",
		name, fullPCPUsOption, other[fullPCPUsOption], running[fullPCPUsOption])}
}

// onlineSiblings restricts each CPU's core to the CPUs that are online:
// thread_siblings_list also names offline threads, and a node booted with
// nosmt has none to share a core with.
func onlineSiblings(siblings map[int]cpuset.Set, online cpuset.Set) map[int]cpuset.Set {
	out := make(map[int]cpuset.Set, len(siblings))
	for c, s := range siblings {
		out[c] = s.Intersection(online)
	}
	return out
}
