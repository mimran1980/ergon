// SPDX-License-Identifier: Apache-2.0

package config

import (
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"

	"sigs.k8s.io/yaml"

	"github.com/mimran1980/ergon/k8s/nri-shared-cpus/internal/cpuset"
)

// Sources are the files a hot-create check reads. Tests point them at a
// fixture tree. An empty KubeletConfig means the final kubelet configuration
// is not mounted; that refuses hot creates and does not stop the process.
type Sources struct {
	// SysRoot is a sysfs root (devices/system/cpu and class/net).
	SysRoot string
	// ProcRoot is a proc root (irq/<n>/smp_affinity_list).
	ProcRoot string
	// KubeletConfig is the kubelet's --config file (the final configuration
	// when the kubelet runs without --config-dir).
	KubeletConfig string
	// KubeletConfigDir is the kubelet's --config-dir. When set, its *.conf
	// drop-ins are merged over KubeletConfig the way the kubelet merges them
	// (lexical walk, JSON merge patch). A missing or unreadable directory, or
	// a drop-in the kubelet would reject, refuses hot creates.
	KubeletConfigDir string
	// ConfigZ is an optional copy of the effective /configz document.
	// When the path is set, the document must exist and agree with the
	// merged configuration.
	ConfigZ string
	// Overrides is an optional kubelet argv file or a directory of them. It is
	// a conflict check, not a merge: a checked flag (or field) that disagrees
	// with the merged configuration refuses. Drop-ins go in KubeletConfigDir.
	Overrides string
	// KubeletConfigHostPath and KubeletConfigDirHostPath are where the node
	// has the mounted KubeletConfig and KubeletConfigDir (the plugin pod sees
	// them under /host). The kubelet's argv names its --config and
	// --config-dir by host path; with these the plugin can tell whether the
	// mounted files are the kubelet's own. Empty means unknown.
	KubeletConfigHostPath    string
	KubeletConfigDirHostPath string
}

// Report is one evaluation of Sources against a shared helper set.
type Report struct {
	// Refusals stop a new hot container. They do not stop the plugin.
	Refusals []string
	// Notes are managed or per-CPU interrupts that are not NIC placement.
	Notes []string
	// AllowedIRQ is the IRQ destination: reserved minus shared, or the whole
	// reserved set when that difference is empty (a one-CPU housekeeping node).
	AllowedIRQ cpuset.Set
	// Isolated is the kernel isolcpus set, used for the exclusive-CPU check.
	Isolated cpuset.Set
	// Checks is every check, in the order to fix them.
	Checks []Check
}

// Err joins the refusals. A clean report returns nil.
func (r Report) Err() error {
	if len(r.Refusals) == 0 {
		return nil
	}
	return errors.New(strings.Join(r.Refusals, "; "))
}

// kubeletBody is the subset of KubeletConfiguration this check reads.
// Pointers distinguish "absent" from an explicit false.
type kubeletBody struct {
	CPUManagerPolicy        string            `json:"cpuManagerPolicy"`
	CPUManagerPolicyOptions map[string]string `json:"cpuManagerPolicyOptions"`
	CPUCFSQuota             *bool             `json:"cpuCFSQuota"`
	ReservedSystemCPUs      string            `json:"reservedSystemCPUs"`
	FeatureGates            map[string]bool   `json:"featureGates"`
}

// Evaluate reads Sources and checks shared against the node contract:
// shared CPUs online, not isolated and not in nohz_full; shared ⊆
// reservedSystemCPUs; static CPU manager; cpuCFSQuota not disabled;
// DisableCPUQuotaWithExclusiveCPUs not explicitly false; on an SMT node the
// shared and reserved CPUs are whole cores and the kubelet runs static with
// full-pcpus-only (skipped without SMT); NIC requested and effective affinity
// inside the IRQ destination. Other interrupts are notes.
func Evaluate(src Sources, shared cpuset.Set) (Report, error) {
	var rep Report
	cpuDir := filepath.Join(src.SysRoot, "devices/system/cpu")
	online, err := readCPUFile(filepath.Join(cpuDir, "online"))
	if err != nil {
		return rep, fmt.Errorf("node contract: %w", err)
	}
	isolated, err := readCPUFile(filepath.Join(cpuDir, "isolated"))
	if err != nil {
		return rep, fmt.Errorf("node contract: %w", err)
	}
	nohz, err := readCPUFile(filepath.Join(cpuDir, "nohz_full"))
	if err != nil {
		return rep, fmt.Errorf("node contract: %w", err)
	}
	rep.Isolated = isolated
	siblings, err := cpuset.ReadSiblings(src.SysRoot, online)
	if err != nil {
		return rep, fmt.Errorf("node contract: %w", err)
	}
	// A core's offline threads do not count: a node booted with nosmt is not SMT.
	siblings = onlineSiblings(siblings, online)

	// The checks are appended in the order to fix them: what hides the rest
	// (the kubelet file) first, the node's boot line and IRQs last.
	body, reserved, kubeErr := loadKubelet(src.KubeletConfig, src.KubeletConfigDir)
	if kubeErr != "" {
		rep.Checks = append(rep.Checks, kubeletFileFailed(kubeErr))
	} else {
		rep.Checks = append(rep.Checks, passCheck("kubelet-config", "read "+src.KubeletConfig,
			"a readable KubeletConfiguration at --kubelet-config"))
		// On an SMT node the running kubelet's own flags overlay the file for
		// every row that checks the kubelet's configuration; elsewhere only
		// its --reserved-cpus does.
		var eff effectiveKubelet
		effBody := body
		found := findKubeletProcs(src.ProcRoot)
		if hasSMT(siblings) {
			eff = effectiveSettings(src, found, body)
			effBody = eff.body
		}
		effReserved, unknown := argvReserved(src, found, reserved, shared)
		eff.reserved = effReserved
		rows := kubeletChecks(effBody, effReserved, shared)
		// The last row is reserved-set.
		if last := len(rows) - 1; len(unknown) > 0 && rows[last].Status == Pass {
			rows[last] = reservedSetUnknown(unknown)
		}
		rep.Checks = append(rep.Checks, rows...)
		rep.Checks = append(rep.Checks, smtChecks(eff, shared, siblings)...)
		rep.AllowedIRQ = irqDestination(effReserved, shared)
		if src.ConfigZ != "" {
			rep.Checks = append(rep.Checks, agreeCheck("kubelet-configz", configZAgrees(src.ConfigZ, effBody, effReserved, hasSMT(siblings)),
				"the /configz copy agrees with the kubelet config file and flags",
				"refresh the configz copy, or fix the kubelet config so the two match"))
		}
		if src.Overrides != "" {
			rep.Checks = append(rep.Checks, agreeCheck("kubelet-overrides", overridesAgree(src.Overrides, body, reserved),
				"flags agree with the kubelet config file",
				"kubelet flags override the file: drop the flag or make it agree with the file"))
		}
	}
	rep.Checks = append(rep.Checks, sharedCPUChecks(shared, online, isolated, nohz)...)
	if kubeErr == "" {
		nic, notes, nicErr := checkNICAffinity(src, rep.AllowedIRQ)
		if nicErr != nil {
			return rep, fmt.Errorf("node contract: %w", nicErr)
		}
		rep.Checks = append(rep.Checks, nic)
		rep.Notes = notes
	}
	for _, c := range rep.Checks {
		if c.Status == Fail {
			rep.Refusals = append(rep.Refusals, c.Detail)
		}
	}
	return rep, nil
}

// RunContract is the hot-create check as a list: Evaluate plus "every
// exclusive CPU is in the kernel isolated set". With no exclusive CPUs that
// last check is skipped, never passed. The plugin and `ergon-cpus explain` both
// read this list.
func RunContract(src Sources, shared, exclusive cpuset.Set) ([]Check, error) {
	rep, err := Evaluate(src, shared)
	if err != nil {
		return nil, err
	}
	return append(rep.Checks, exclusiveCheck(rep.Isolated, exclusive)), nil
}

// CheckReservedSet is the one contract check every shared-CPU opt-in needs,
// hot or not: a shared CPU outside reservedSystemCPUs can also be handed to
// another pod as an exclusive one. It reads only what names that set (the
// kubelet file and drop-ins, the running kubelet's --reserved-cpus, and the
// configz and overrides copies when mounted), and each mounted one has to be
// readable and hold the shared CPUs. With no kubelet config mounted the
// answer is unknown, not wrong, and it passes.
func CheckReservedSet(src Sources, shared cpuset.Set) error {
	if src.KubeletConfig == "" {
		return nil
	}
	_, reserved, kubeErr := loadKubelet(src.KubeletConfig, src.KubeletConfigDir)
	if kubeErr != "" {
		return &ContractError{Checks: []Check{kubeletFileFailed(kubeErr)}}
	}
	running, unknown := argvReserved(src, findKubeletProcs(src.ProcRoot), reserved, shared)
	sets := []cpuset.Set{running}
	if src.ConfigZ != "" {
		body, err := readKubeletFile(src.ConfigZ)
		var live cpuset.Set
		if err == nil {
			live, err = parseMaybeCPUList(body.ReservedSystemCPUs)
		}
		if err != nil {
			return reservedUnknown("kubelet-configz", fmt.Sprintf("kubelet configz: %v", err))
		}
		sets = append(sets, live)
	}
	if src.Overrides != "" {
		_, text, _, err := scanOverrides(src.Overrides)
		var flag cpuset.Set
		if err == nil && text != nil {
			flag, err = parseMaybeCPUList(*text)
		}
		if err != nil {
			return reservedUnknown("kubelet-overrides", fmt.Sprintf("kubelet overrides: %v", err))
		}
		if text != nil {
			sets = append(sets, flag)
		}
	}
	for _, set := range sets {
		if c := reservedSetCheck(set, shared); c.Status == Fail {
			return &ContractError{Checks: []Check{c}}
		}
	}
	if len(unknown) > 0 {
		return &ContractError{Checks: []Check{reservedSetUnknown(unknown)}}
	}
	return nil
}

// reservedSetUnknown is the reserved-set row when the running kubelet's set
// cannot be told.
func reservedSetUnknown(why []string) Check {
	return failCheck("reserved-set", "reserved set unknown: "+strings.Join(why, "; "),
		"the running kubelet's reserved CPUs, from its flags or its own config file",
		mountKubeletConfig+", fix the kubelet flags, or fix the host proc mount (chart hostContract.proc)")
}

func reservedUnknown(name, detail string) error {
	return &ContractError{Checks: []Check{failCheck(name, detail, "a readable copy of the kubelet's settings",
		"fix the mounted file, or turn its chart hostContract entry off")}}
}

func kubeletFileFailed(detail string) Check {
	return failCheck("kubelet-config", detail,
		"a readable KubeletConfiguration at --kubelet-config",
		"mount the kubelet config read-only into the plugin pod (chart hostContract.kubeletConfig) and make it parse")
}

// CheckContract is the hot-create check. A failure is a *ContractError that
// carries the failed checks, ranked; its Error text is every failure's full
// detail, and Short is the one-line message for the pod.
func CheckContract(src Sources, shared, exclusive cpuset.Set) error {
	checks, err := RunContract(src, shared, exclusive)
	if err != nil {
		return err
	}
	var failed []Check
	for _, c := range checks {
		if c.Status == Fail {
			failed = append(failed, c)
		}
	}
	if len(failed) == 0 {
		return nil
	}
	return &ContractError{Checks: failed}
}

func loadKubelet(path, dir string) (kubeletBody, cpuset.Set, string) {
	if path == "" {
		return kubeletBody{}, cpuset.Set{}, "kubelet configuration is not mounted"
	}
	var body kubeletBody
	var err error
	if dir == "" {
		body, err = readKubeletFile(path)
	} else {
		body, err = readKubeletMerged(path, dir)
	}
	if err != nil {
		return kubeletBody{}, cpuset.Set{}, fmt.Sprintf("kubelet configuration: %v", err)
	}
	reserved, err := parseMaybeCPUList(body.ReservedSystemCPUs)
	if err != nil {
		return kubeletBody{}, cpuset.Set{}, fmt.Sprintf("kubelet configuration: reservedSystemCPUs: %v", err)
	}
	return body, reserved, ""
}

// dropInSuffix is the only suffix the kubelet reads from --config-dir.
const dropInSuffix = ".conf"

// readKubeletMerged is the kubelet's --config plus --config-dir merge
// (cmd/kubelet/app/server.go mergeKubeletConfigurations): walk dir in
// lexical order, descending into subdirectories; skip every file whose
// extension is not .conf; refuse an empty drop-in, one that is not a
// kubelet.config.k8s.io/v1beta1 KubeletConfiguration, and one that does not
// parse; apply each as a JSON merge patch (RFC 7386: later fields replace
// earlier ones, lists are replaced whole, maps merge key by key, null
// deletes). JSON and YAML both parse. A missing or unreadable dir is an
// error, as it is for the kubelet.
func readKubeletMerged(path, dir string) (kubeletBody, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return kubeletBody{}, err
	}
	merged, err := yamlObject(data)
	if err != nil {
		return kubeletBody{}, fmt.Errorf("%s: %w", path, err)
	}
	if inner, ok := merged["kubeletconfig"].(map[string]any); ok {
		merged = inner
	}
	// Only the base: the kubelet keeps drop-ins as raw maps and decodes the
	// merge with encoding/json, which takes a mis-cased key.
	dropMiscasedFields(merged)
	info, err := os.Stat(dir)
	if err != nil {
		return kubeletBody{}, fmt.Errorf("drop-in directory: %w", err)
	}
	if !info.IsDir() {
		return kubeletBody{}, fmt.Errorf("drop-in directory %s: not a directory", dir)
	}
	walkErr := filepath.WalkDir(dir, func(p string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() || filepath.Ext(d.Name()) != dropInSuffix {
			return nil
		}
		patch, err := readDropIn(p)
		if err != nil {
			return fmt.Errorf("drop-in %s: %w", p, err)
		}
		merged = mergePatch(merged, patch).(map[string]any)
		return nil
	})
	if walkErr != nil {
		return kubeletBody{}, walkErr
	}
	return decodeBody(merged)
}

// kubeletGroupVersion and kubeletKind are the type metadata the kubelet
// requires on every drop-in.
const (
	kubeletGroupVersion = "kubelet.config.k8s.io/v1beta1"
	kubeletKind         = "KubeletConfiguration"
)

func readDropIn(path string) (map[string]any, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return nil, err
	}
	if len(data) == 0 {
		return nil, errors.New("empty")
	}
	obj, err := yamlObject(data)
	if err != nil {
		return nil, err
	}
	if obj["apiVersion"] != kubeletGroupVersion || obj["kind"] != kubeletKind {
		return nil, fmt.Errorf("apiVersion/kind %v/%v, want %s/%s", obj["apiVersion"], obj["kind"], kubeletGroupVersion, kubeletKind)
	}
	return obj, nil
}

// yamlObject parses JSON or YAML into a JSON object. Duplicate keys are
// refused: which value the kubelet's strict decoder would keep is not a
// question this check answers.
func yamlObject(data []byte) (map[string]any, error) {
	js, err := yaml.YAMLToJSONStrict(data)
	if err != nil {
		return nil, err
	}
	var obj map[string]any
	if err := json.Unmarshal(js, &obj); err != nil {
		return nil, err
	}
	if obj == nil {
		return nil, errors.New("not a configuration object")
	}
	return obj, nil
}

// mergePatch applies patch to target as RFC 7386 JSON merge patch.
func mergePatch(target, patch any) any {
	p, ok := patch.(map[string]any)
	if !ok {
		return patch
	}
	t, ok := target.(map[string]any)
	if !ok {
		t = map[string]any{}
	}
	for k, v := range p {
		if v == nil {
			delete(t, k)
			continue
		}
		t[k] = mergePatch(t[k], v)
	}
	return t
}

func readKubeletFile(path string) (kubeletBody, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return kubeletBody{}, err
	}
	var obj map[string]any
	if err := yaml.Unmarshal(data, &obj); err != nil {
		return kubeletBody{}, err
	}
	if inner, ok := obj["kubeletconfig"].(map[string]any); ok {
		obj = inner
	}
	dropMiscasedFields(obj)
	return decodeBody(obj)
}

// checkedFields are the json names kubeletBody reads.
var checkedFields = []string{"cpuManagerPolicy", "cpuManagerPolicyOptions", "cpuCFSQuota", "reservedSystemCPUs", "featureGates"}

// dropMiscasedFields deletes keys that match a checked field only when case
// is ignored. The kubelet decodes its --config file case-sensitively
// (apimachinery UnmarshalCaseSensitivePreserveInts), so such a key is an
// unknown field it ignores; encoding/json would otherwise take it.
func dropMiscasedFields(obj map[string]any) {
	for k := range obj {
		for _, f := range checkedFields {
			if k != f && strings.EqualFold(k, f) {
				delete(obj, k)
			}
		}
	}
}

// decodeBody decodes the checked fields with encoding/json, as the kubelet
// decodes its merged --config-dir result.
func decodeBody(obj map[string]any) (kubeletBody, error) {
	out, err := json.Marshal(obj)
	if err != nil {
		return kubeletBody{}, err
	}
	var body kubeletBody
	if err := json.Unmarshal(out, &body); err != nil {
		return kubeletBody{}, err
	}
	return body, nil
}

// irqDestination is H \ S. When that is empty the only housekeeping CPU is
// also the helper CPU, and NIC affinity may sit on it.
func irqDestination(reserved, shared cpuset.Set) cpuset.Set {
	dest := reserved.Difference(shared)
	if dest.IsEmpty() {
		return reserved
	}
	return dest
}

// configZAgrees compares /configz with the kubelet file. The full-pcpus-only
// option is compared only on an SMT node: without SMT it does nothing, and a
// node that sets it only by flag must not start refusing hot pods for it.
func configZAgrees(path string, file kubeletBody, reserved cpuset.Set, smt bool) string {
	body, err := readKubeletFile(path)
	if err != nil {
		return fmt.Sprintf("configz: %v", err)
	}
	live, err := parseMaybeCPUList(body.ReservedSystemCPUs)
	if err != nil {
		return fmt.Sprintf("configz: reservedSystemCPUs: %v", err)
	}
	var diff []string
	if body.CPUManagerPolicy != file.CPUManagerPolicy {
		diff = append(diff, "cpuManagerPolicy")
	}
	if smt && optionOn(body.CPUManagerPolicyOptions[fullPCPUsOption]) != optionOn(file.CPUManagerPolicyOptions[fullPCPUsOption]) {
		diff = append(diff, "cpuManagerPolicyOptions")
	}
	if quotaDisabled(body.CPUCFSQuota) != quotaDisabled(file.CPUCFSQuota) {
		diff = append(diff, "cpuCFSQuota")
	}
	if !live.Equals(reserved) {
		diff = append(diff, "reservedSystemCPUs")
	}
	if gateDisabled(body.FeatureGates) != gateDisabled(file.FeatureGates) {
		diff = append(diff, "DisableCPUQuotaWithExclusiveCPUs")
	}
	if len(diff) == 0 {
		return ""
	}
	return "configz disagrees with the kubelet configuration: " + strings.Join(diff, ", ")
}

func quotaDisabled(v *bool) bool { return v != nil && !*v }

func gateDisabled(m map[string]bool) bool {
	if m == nil {
		return false
	}
	v, ok := m["DisableCPUQuotaWithExclusiveCPUs"]
	return ok && !v
}

func overridesAgree(path string, file kubeletBody, reserved cpuset.Set) string {
	policy, reservedText, quota, err := scanOverrides(path)
	if err != nil {
		return fmt.Sprintf("kubelet overrides: %v", err)
	}
	var diff []string
	if policy != "" && policy != file.CPUManagerPolicy {
		diff = append(diff, "--cpu-manager-policy")
	}
	if reservedText != nil {
		got, err := parseMaybeCPUList(*reservedText)
		if err != nil {
			return fmt.Sprintf("kubelet overrides: reserved-cpus: %v", err)
		}
		if !got.Equals(reserved) {
			diff = append(diff, "--reserved-cpus")
		}
	}
	if quota != nil && quotaDisabled(quota) != quotaDisabled(file.CPUCFSQuota) {
		diff = append(diff, "--cpu-cfs-quota")
	}
	if len(diff) == 0 {
		return ""
	}
	return "conflicting command-line override: " + strings.Join(diff, ", ")
}

// scanOverrides reads one argv file or every regular file in a directory.
// The last occurrence of each checked flag wins. YAML drop-ins that set the
// same fields count as overrides too. A nil reserved means nothing sets it;
// an empty one clears it.
func scanOverrides(path string) (policy string, reserved *string, quota *bool, err error) {
	info, err := os.Stat(path)
	if err != nil {
		return "", nil, nil, err
	}
	var files []string
	if info.IsDir() {
		entries, err := os.ReadDir(path)
		if err != nil {
			return "", nil, nil, err
		}
		for _, e := range entries {
			if e.IsDir() {
				continue
			}
			files = append(files, filepath.Join(path, e.Name()))
		}
		sort.Strings(files)
	} else {
		files = []string{path}
	}
	for _, f := range files {
		data, err := os.ReadFile(f)
		if err != nil {
			return "", nil, nil, err
		}
		text := string(data)
		p, r, q := flagsIn(text)
		if p != "" {
			policy = p
		}
		if r != nil {
			reserved = r
		}
		if q != nil {
			quota = q
		}
		var body kubeletBody
		if yaml.Unmarshal(data, &body) == nil {
			if body.CPUManagerPolicy != "" {
				policy = body.CPUManagerPolicy
			}
			var keys map[string]any
			if yaml.Unmarshal(data, &keys) == nil {
				if _, ok := keys["reservedSystemCPUs"]; ok {
					reserved = &body.ReservedSystemCPUs
				}
			}
			if body.CPUCFSQuota != nil {
				quota = body.CPUCFSQuota
			}
		}
	}
	return policy, reserved, quota, nil
}

func flagsIn(text string) (policy string, reserved *string, quota *bool) {
	toks := strings.Fields(text)
	for i := 0; i < len(toks); i++ {
		key, val, has := strings.Cut(toks[i], "=")
		take := func() (string, bool) {
			if has {
				return val, true
			}
			if i+1 < len(toks) && !strings.HasPrefix(toks[i+1], "-") {
				i++
				return toks[i], true
			}
			return "", false
		}
		switch key {
		case "--cpu-manager-policy":
			if v, ok := take(); ok {
				policy = v
			}
		case "--reserved-cpus":
			if v, ok := take(); ok {
				reserved = &v
			}
		case "--cpu-cfs-quota":
			if v, ok := take(); ok {
				if b, ok := parseBoolFlag(v); ok {
					quota = &b
				}
			} else {
				on := true
				quota = &on
			}
		}
	}
	return policy, reserved, quota
}

func parseBoolFlag(s string) (bool, bool) {
	switch strings.ToLower(s) {
	case "1", "t", "true", "y", "yes":
		return true, true
	case "0", "f", "false", "n", "no":
		return false, true
	default:
		return false, false
	}
}

// parseKubeletBool reads a bool as the kubelet reads a policy option value,
// with strconv.ParseBool: there is no "yes".
func parseKubeletBool(s string) (bool, bool) {
	b, err := strconv.ParseBool(s)
	return b, err == nil
}

// optionOn is whether a kubelet policy option value switches the option on;
// an unset or unparsable value is off.
func optionOn(v string) bool {
	b, _ := parseKubeletBool(v)
	return b
}

func parseMaybeCPUList(s string) (cpuset.Set, error) {
	if strings.TrimSpace(s) == "" {
		return cpuset.Set{}, nil
	}
	return cpuset.Parse(s)
}

// checkNICAffinity checks requested and effective affinity of every hardware
// NIC under sys/class/net. Interfaces with no device directory (bridges,
// veth, lo) are not NIC inventory. A Hyper-V synthetic NIC (hv_netvsc, Azure)
// has no PCI interrupt: the host signals each VMBus channel on the CPU in its
// channels/<relid>/cpu, so that CPU is the channel's affinity, requested and
// effective. Missing inventory or an unreadable NIC mask is a refusal. Other
// /proc/irq entries are notes.
func checkNICAffinity(src Sources, allowed cpuset.Set) (check Check, notes []string, err error) {
	refusals, notes, summary, err := nicRefusals(src, allowed)
	if err != nil {
		return Check{}, nil, err
	}
	return nicAffinityCheck(refusals, summary, allowed), notes, nil
}

// nicRefusals is the NIC walk behind checkNICAffinity. summary names each NIC
// and how many interrupts (or VMBus channels) it was checked on.
func nicRefusals(src Sources, allowed cpuset.Set) (refusals, notes []string, summary string, err error) {
	nics, err := hardwareNICs(src.SysRoot, src.ProcRoot)
	if err != nil {
		return []string{err.Error()}, nil, "", nil
	}
	nicIRQs := map[int]bool{}
	var parts []string
	for _, n := range nics {
		iface := filepath.Join(src.SysRoot, "class/net", n.name)
		ena, driverErr := isENA(iface)
		if driverErr != nil {
			refusals = append(refusals, fmt.Sprintf("NIC %s: %v", n.name, driverErr))
		}
		var handlers map[int]string
		var carrierChanges string
		if ena {
			var handlerErr error
			carrierChanges, handlers, handlerErr = enaIRQSnapshot(src.SysRoot, iface, n.irqs)
			if handlerErr != nil {
				refusals = append(refusals, fmt.Sprintf("NIC %s: %v", n.name, handlerErr))
			}
		}
		checked := len(n.channels)
		for _, irq := range n.irqs {
			nicIRQs[irq] = true
			if (ena && handlers[irq] == "") || (!ena && noIRQDir(src.ProcRoot, irq)) {
				continue
			}
			checked++
			req, reqErr := readIRQAffinity(src.ProcRoot, irq, false)
			eff, effErr := readIRQAffinity(src.ProcRoot, irq, true)
			if reqErr != nil || effErr != nil {
				refusals = append(refusals, fmt.Sprintf("NIC %s irq %d: unreadable affinity mask", n.name, irq))
				continue
			}
			if !req.IsSubsetOf(allowed) || !eff.IsSubsetOf(allowed) {
				refusals = append(refusals, fmt.Sprintf(
					"NIC requested/effective affinity overlap: %s irq %d requested %s effective %s, allowed %s",
					n.name, irq, req, eff, allowed))
			}
		}
		if ena && handlers != nil {
			if err := checkENAHandlers(src.SysRoot, iface, carrierChanges, handlers); err != nil {
				refusals = append(refusals, fmt.Sprintf("NIC %s: %v", n.name, err))
			}
		}
		parts = append(parts, fmt.Sprintf("%s (%d)", n.name, checked))
		for _, ch := range n.channels {
			cpu, cpuErr := readChannelCPU(ch.path)
			if cpuErr != nil {
				refusals = append(refusals, fmt.Sprintf("NIC %s vmbus channel %d: unreadable cpu", n.name, ch.relid))
				continue
			}
			if !allowed.Contains(cpu) {
				refusals = append(refusals, fmt.Sprintf("NIC %s vmbus channel %d on CPU %d, allowed %s",
					n.name, ch.relid, cpu, allowed))
			}
		}
	}
	notes, err = otherIRQNotes(src.ProcRoot, nicIRQs)
	if err != nil {
		return nil, nil, "", err
	}
	return refusals, notes, strings.Join(parts, ", "), nil
}

func isENA(iface string) (bool, error) {
	driver, err := os.Readlink(filepath.Join(iface, "device/driver"))
	if errors.Is(err, fs.ErrNotExist) {
		return false, nil
	}
	return filepath.Base(driver) == "ena", err
}

func enaIRQSnapshot(sysRoot, iface string, irqs []int) (string, map[int]string, error) {
	carrierChanges, err := os.ReadFile(filepath.Join(iface, "carrier_changes"))
	if err != nil {
		return "", nil, err
	}
	actions, err := irqActions(sysRoot, irqs)
	return string(carrierChanges), actions, err
}

// A ring resize frees ENA's queue handlers without freeing the MSI-X vectors.
// The old affinity files can still be read until the descriptors are freed.
func irqActions(sysRoot string, irqs []int) (map[int]string, error) {
	actions := make(map[int]string, len(irqs))
	for _, irq := range irqs {
		path := filepath.Join(sysRoot, "kernel/irq", strconv.Itoa(irq), "actions")
		data, err := os.ReadFile(path)
		if err != nil {
			return nil, fmt.Errorf("irq %d: cannot read installed handlers: %w", irq, err)
		}
		actions[irq] = strings.TrimSpace(string(data))
	}
	return actions, nil
}

// Confirm the handlers still match after the affinity reads. ENA cycles the
// carrier when rebuilding an active link, even if it restores the same IRQ
// numbers and handler names. An up ENA NIC needs at least its management
// handler and one per RX queue. Extra vectors may have no handler.
func checkENAHandlers(sysRoot, iface, carrierChanges string, before map[int]string) error {
	data, err := os.ReadFile(filepath.Join(iface, "flags"))
	if err != nil {
		return err
	}
	flags, err := strconv.ParseUint(strings.TrimSpace(string(data)), 0, 32)
	if err != nil {
		return fmt.Errorf("flags: %w", err)
	}
	const iffUp = 1
	if flags&iffUp != 0 {
		queues, err := filepath.Glob(filepath.Join(iface, "queues/rx-*"))
		if err != nil {
			return err
		}
		handled := 0
		for _, action := range before {
			if action != "" {
				handled++
			}
		}
		if handled <= len(queues) {
			return fmt.Errorf("rebuilding its interrupts (%d have a handler), try again", handled)
		}
	}
	irqs, err := ifaceIRQs(iface)
	if err != nil {
		return err
	}
	after, err := irqActions(sysRoot, irqs)
	if err != nil {
		return err
	}
	if !maps.Equal(before, after) {
		return errors.New("interrupt handlers changed during the affinity check, try again")
	}
	current, err := os.ReadFile(filepath.Join(iface, "carrier_changes"))
	if err != nil {
		return err
	}
	if carrierChanges != string(current) {
		return errors.New("carrier changed during the affinity check, try again")
	}
	return nil
}

// noIRQDir is true for a vector the kernel lists but never requested: it
// makes /proc/irq/<n> with the first handler, so a NIC that was never brought
// up has vectors with none, and they cannot fire. Without /proc/irq itself
// nothing is known.
func noIRQDir(procRoot string, irq int) bool {
	dir := filepath.Join(procRoot, "irq")
	if _, err := os.Stat(dir); err != nil {
		return false
	}
	_, err := os.Stat(filepath.Join(dir, strconv.Itoa(irq)))
	return errors.Is(err, fs.ErrNotExist)
}

type nicInfo struct {
	name     string
	irqs     []int
	channels []vmbusChannel
}

// vmbusChannel is one VMBus channel of a synthetic NIC: its relid and its
// cpu file.
type vmbusChannel struct {
	relid int
	path  string
}

func hardwareNICs(sysRoot, procRoot string) ([]nicInfo, error) {
	netDir := filepath.Join(sysRoot, "class/net")
	entries, err := os.ReadDir(netDir)
	if err != nil {
		return nil, fmt.Errorf("no NIC inventory: %w", err)
	}
	var out []nicInfo
	for _, e := range entries {
		name := e.Name()
		if name == "lo" {
			continue
		}
		dev := filepath.Join(netDir, name, "device")
		st, err := os.Stat(dev)
		if err != nil || !st.IsDir() {
			continue
		}
		irqs, err := ifaceIRQs(filepath.Join(netDir, name))
		if err != nil {
			return nil, fmt.Errorf("NIC %s: %w", name, err)
		}
		var channels []vmbusChannel
		if len(irqs) == 0 {
			channels, err = vmbusChannels(dev)
			if err != nil {
				return nil, fmt.Errorf("NIC %s: %w", name, err)
			}
		}
		if len(irqs) == 0 && len(channels) == 0 {
			return nil, fmt.Errorf("NIC %s: no NIC interrupt found: %s", name, nicEvidence(sysRoot, procRoot, name))
		}
		out = append(out, nicInfo{name: name, irqs: irqs, channels: channels})
	}
	sort.Slice(out, func(i, j int) bool { return out[i].name < out[j].name })
	if len(out) == 0 {
		return nil, errors.New("no NIC inventory")
	}
	return out, nil
}

func ifaceIRQs(iface string) ([]int, error) {
	msi := filepath.Join(iface, "device/msi_irqs")
	entries, err := os.ReadDir(msi)
	if err == nil {
		var irqs []int
		for _, e := range entries {
			n, conv := strconv.Atoi(e.Name())
			if conv != nil || n < 0 {
				continue
			}
			irqs = append(irqs, n)
		}
		sort.Ints(irqs)
		return irqs, nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return nil, err
	}
	data, err := os.ReadFile(filepath.Join(iface, "device/irq"))
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	n, err := strconv.Atoi(strings.TrimSpace(string(data)))
	if err != nil {
		return nil, fmt.Errorf("device/irq: %w", err)
	}
	if n <= 0 {
		return nil, nil
	}
	return []int{n}, nil
}

// vmbusChannels lists device/channels/<relid> of a VMBus device, sorted by
// relid. A device without that directory has none.
func vmbusChannels(dev string) ([]vmbusChannel, error) {
	dir := filepath.Join(dev, "channels")
	entries, err := os.ReadDir(dir)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	var out []vmbusChannel
	for _, e := range entries {
		n, conv := strconv.Atoi(e.Name())
		if conv != nil || n < 0 {
			continue
		}
		out = append(out, vmbusChannel{relid: n, path: filepath.Join(dir, e.Name(), "cpu")})
	}
	sort.Slice(out, func(i, j int) bool { return out[i].relid < out[j].relid })
	return out, nil
}

// readChannelCPU reads a VMBus channel's target CPU.
func readChannelCPU(path string) (int, error) {
	data, err := os.ReadFile(path)
	if err != nil {
		return 0, err
	}
	n, err := strconv.Atoi(strings.TrimSpace(string(data)))
	if err != nil {
		return 0, fmt.Errorf("%s: %w", path, err)
	}
	if n < 0 {
		return 0, fmt.Errorf("%s: negative CPU %d", path, n)
	}
	return n, nil
}

func readIRQAffinity(procRoot string, irq int, effective bool) (cpuset.Set, error) {
	dir := filepath.Join(procRoot, "irq", strconv.Itoa(irq))
	listName, maskName := "smp_affinity_list", "smp_affinity"
	if effective {
		listName, maskName = "effective_affinity_list", "effective_affinity"
	}
	data, err := os.ReadFile(filepath.Join(dir, listName))
	if err == nil {
		s, perr := cpuset.Parse(string(data))
		if perr != nil {
			return cpuset.Set{}, fmt.Errorf("%s: %w", listName, perr)
		}
		return s, nil
	}
	if !errors.Is(err, fs.ErrNotExist) {
		return cpuset.Set{}, err
	}
	data, err = os.ReadFile(filepath.Join(dir, maskName))
	if err != nil {
		return cpuset.Set{}, fmt.Errorf("unreadable affinity: %w", err)
	}
	return parseAffinityMask(string(data))
}

// parseAffinityMask reads a kernel smp_affinity bitmask. The rightmost
// comma-separated word is CPUs 0-31.
func parseAffinityMask(s string) (cpuset.Set, error) {
	text := strings.TrimSpace(s)
	if text == "" {
		return cpuset.Set{}, errors.New("empty affinity mask")
	}
	parts := strings.Split(text, ",")
	var cpus []int
	group := 0
	for i := len(parts) - 1; i >= 0; i-- {
		word := strings.TrimSpace(parts[i])
		if word == "" || len(word) > 8 {
			return cpuset.Set{}, fmt.Errorf("affinity mask %q", s)
		}
		v, err := strconv.ParseUint(word, 16, 32)
		if err != nil {
			return cpuset.Set{}, fmt.Errorf("affinity mask %q: %w", s, err)
		}
		for b := 0; b < 32; b++ {
			if v&(uint64(1)<<uint(b)) != 0 {
				cpus = append(cpus, group*32+b)
			}
		}
		group++
	}
	if len(cpus) == 0 {
		return cpuset.Set{}, errors.New("empty affinity mask")
	}
	return cpuset.New(cpus...), nil
}

func otherIRQNotes(procRoot string, nicIRQs map[int]bool) ([]string, error) {
	dir := filepath.Join(procRoot, "irq")
	entries, err := os.ReadDir(dir)
	if err != nil {
		if errors.Is(err, fs.ErrNotExist) {
			return nil, nil
		}
		return nil, err
	}
	var notes []string
	for _, e := range entries {
		n, conv := strconv.Atoi(e.Name())
		if conv != nil || nicIRQs[n] {
			continue
		}
		req, reqErr := readIRQAffinity(procRoot, n, false)
		if reqErr != nil {
			notes = append(notes, fmt.Sprintf("other irq %d affinity unreadable", n))
			continue
		}
		notes = append(notes, fmt.Sprintf("other irq %d requested %s", n, req))
	}
	sort.Strings(notes)
	return notes, nil
}
