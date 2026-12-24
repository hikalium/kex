//! Names the scanner must know because the C grammar alone cannot tell what
//! they do: macros that define symbols, and attributes around declarations.
//!
//! The definition rules started from `regex_c` and `regex_asm` in the
//! kernel's `scripts/tags.sh`.

use crate::DefKind;

/// A macro whose invocation defines symbols named after one of its arguments.
#[derive(Clone, Copy)]
pub struct Rule {
    /// Macro name. A trailing `#` stands for one decimal digit and a
    /// trailing `*` for any ending.
    pub name: &'static str,
    /// Which argument carries the name, counted from 0.
    pub arg: usize,
    /// Kind, prefix and suffix around the argument for each generated symbol.
    pub defs: &'static [Generated],
}

pub type Generated = (DefKind, &'static str, &'static str);

const fn rule(name: &'static str, arg: usize, defs: &'static [Generated]) -> Rule {
    Rule { name, arg, defs }
}

const F: DefKind = DefKind::Function;
const V: DefKind = DefKind::Variable;
const S: DefKind = DefKind::Struct;
const T: DefKind = DefKind::Typedef;

const FUNCTION: &[Generated] = &[(F, "", "")];
const VARIABLE: &[Generated] = &[(V, "", "")];
const STRUCT: &[Generated] = &[(S, "", "")];
const LABEL: &[Generated] = &[(DefKind::Label, "", "")];

/// Wrappers that `SYSCALL_DEFINEn` expands to on the supported architectures.
const SYSCALL: &[Generated] = &[
    (F, "sys_", ""),
    (F, "__do_sys_", ""),
    (F, "__se_sys_", ""),
    (F, "__x64_sys_", ""),
    (F, "__ia32_sys_", ""),
    (F, "__arm64_sys_", ""),
    (F, "__riscv_sys_", ""),
];
const COMPAT_SYSCALL: &[Generated] = &[
    (F, "compat_sys_", ""),
    (F, "__do_compat_sys_", ""),
    (F, "__se_compat_sys_", ""),
    (F, "__ia32_compat_sys_", ""),
    (F, "__arm64_compat_sys_", ""),
    (F, "__riscv_compat_sys_", ""),
];
/// The stubs that `COND_SYSCALL` makes for a system call that may be absent.
const COND_SYSCALL: &[Generated] = &[
    (F, "sys_", ""),
    (F, "__x64_sys_", ""),
    (F, "__ia32_sys_", ""),
    (F, "__arm64_sys_", ""),
    (F, "__riscv_sys_", ""),
];
const COND_SYSCALL_COMPAT: &[Generated] = &[
    (F, "compat_sys_", ""),
    (F, "__ia32_compat_sys_", ""),
    (F, "__arm64_compat_sys_", ""),
    (F, "__riscv_compat_sys_", ""),
];
const GROUPS: &[Generated] = &[(V, "", "_groups"), (V, "", "_group")];
const BUFFER_FNS: &[Generated] = &[
    (F, "buffer_", ""),
    (F, "set_buffer_", ""),
    (F, "clear_buffer_", ""),
];
const TAS_BUFFER_FNS: &[Generated] = &[(F, "test_set_buffer_", ""), (F, "test_clear_buffer_", "")];
/// What `DECLARE_TRACE` and `DEFINE_EVENT` make for one tracepoint.
const TRACEPOINT: &[Generated] = &[
    (F, "trace_", ""),
    (F, "trace_", "_enabled"),
    (F, "__traceiter_", ""),
    (F, "__probestub_", ""),
    (V, "__tracepoint_", ""),
];
const EVENT: &[Generated] = &[
    (F, "trace_", ""),
    (F, "trace_", "_enabled"),
    (F, "__traceiter_", ""),
    (F, "__probestub_", ""),
    (V, "__tracepoint_", ""),
    (V, "event_", ""),
];
const EVENT_CLASS: &[Generated] = &[
    (S, "trace_event_raw_", ""),
    (S, "trace_event_data_offsets_", ""),
    (F, "trace_event_raw_event_", ""),
    (F, "trace_raw_output_", ""),
    (F, "perf_trace_", ""),
    (V, "print_fmt_", ""),
    (V, "event_class_", ""),
];
/// `TRACE_EVENT` is an event class and one event of the same name.
const TRACE_EVENT: &[Generated] = &[
    (F, "trace_", ""),
    (F, "trace_", "_enabled"),
    (F, "__traceiter_", ""),
    (F, "__probestub_", ""),
    (V, "__tracepoint_", ""),
    (V, "event_", ""),
    (S, "trace_event_raw_", ""),
    (S, "trace_event_data_offsets_", ""),
    (F, "trace_event_raw_event_", ""),
    (F, "trace_raw_output_", ""),
    (F, "perf_trace_", ""),
    (V, "print_fmt_", ""),
    (V, "event_class_", ""),
];
const PAGEFLAG: &[Generated] = &[(F, "Page", ""), (F, "SetPage", ""), (F, "ClearPage", "")];
const UNDERSCORE_PAGEFLAG: &[Generated] = &[(F, "__SetPage", ""), (F, "__ClearPage", "")];
const PAGE_TYPE: &[Generated] = &[
    (F, "Page", ""),
    (F, "__SetPage", ""),
    (F, "__ClearPage", ""),
];
const DEV_ATTR: &[Generated] = &[(V, "dev_attr_", "")];
const DRIVER_ATTR: &[Generated] = &[(V, "driver_attr_", "")];
const CLASS_ATTR: &[Generated] = &[(V, "class_attr_", "")];
const BUS_ATTR: &[Generated] = &[(V, "bus_attr_", "")];
const BIN_ATTR: &[Generated] = &[(V, "bin_attr_", "")];
const SENSOR_ATTR: &[Generated] = &[(V, "sensor_dev_attr_", "")];
const FOPS: &[Generated] = &[(V, "", "_fops"), (F, "", "_open")];
const FOPS_NAMED: &[Generated] = &[(V, "", ""), (F, "", "_open")];
const GUARD: &[Generated] = &[
    (T, "class_", "_t"),
    (F, "class_", "_constructor"),
    (F, "class_", "_destructor"),
];

pub const C_RULES: &[Rule] = &[
    rule("SYSCALL_DEFINE#", 0, SYSCALL),
    rule("COMPAT_SYSCALL_DEFINE#", 0, COMPAT_SYSCALL),
    rule("BPF_CALL_#", 0, FUNCTION),
    rule("TRACE_EVENT", 0, TRACE_EVENT),
    rule("TRACE_EVENT_CONDITION", 0, TRACE_EVENT),
    rule("TRACE_EVENT_FN", 0, TRACE_EVENT),
    rule("TRACE_EVENT_FN_COND", 0, TRACE_EVENT),
    rule("TRACE_EVENT_RCU", 0, TRACE_EVENT),
    rule("TRACE_EVENT_SYSCALL", 0, TRACE_EVENT),
    rule("DECLARE_EVENT_CLASS", 0, EVENT_CLASS),
    rule("DECLARE_TRACE", 0, TRACEPOINT),
    rule("DECLARE_TRACE_CONDITION", 0, TRACEPOINT),
    rule("DEFINE_EVENT", 1, EVENT),
    rule("DEFINE_EVENT_PRINT", 1, EVENT),
    rule("DEFINE_EVENT_CONDITION", 1, EVENT),
    rule("DEFINE_EVENT_FN", 1, EVENT),
    rule(
        "DEFINE_INSN_CACHE_OPS",
        0,
        &[(F, "get_", "_slot"), (F, "free_", "_slot")],
    ),
    rule("DEFINE_IDTENTRY*", 0, FUNCTION),
    rule("DEFINE_INTERRUPT_HANDLER*", 0, FUNCTION),
    rule("DEFINE_FREE", 0, &[(F, "__free_", "")]),
    rule("DEFINE_CLASS", 0, GUARD),
    rule("DEFINE_GUARD", 0, GUARD),
    rule("DEFINE_LOCK_GUARD_#", 0, GUARD),
    rule("PAGEFLAG", 0, PAGEFLAG),
    rule("__PAGEFLAG", 0, UNDERSCORE_PAGEFLAG),
    rule("PAGEFLAG_FALSE", 0, PAGEFLAG),
    rule("TESTPAGEFLAG", 0, &[(F, "Page", "")]),
    rule("TESTPAGEFLAG_FALSE", 0, &[(F, "Page", "")]),
    rule("SETPAGEFLAG", 0, &[(F, "SetPage", "")]),
    rule("SETPAGEFLAG_NOOP", 0, &[(F, "SetPage", "")]),
    rule("__SETPAGEFLAG", 0, &[(F, "__SetPage", "")]),
    rule("CLEARPAGEFLAG", 0, &[(F, "ClearPage", "")]),
    rule("CLEARPAGEFLAG_NOOP", 0, &[(F, "ClearPage", "")]),
    rule("__CLEARPAGEFLAG", 0, &[(F, "__ClearPage", "")]),
    rule("__CLEARPAGEFLAG_NOOP", 0, &[(F, "__ClearPage", "")]),
    rule("TESTSETFLAG", 0, &[(F, "TestSetPage", "")]),
    rule("TESTCLEARFLAG", 0, &[(F, "TestClearPage", "")]),
    rule("__TESTCLEARFLAG", 0, &[(F, "__TestClearPage", "")]),
    rule("TESTCLEARFLAG_FALSE", 0, &[(F, "TestClearPage", "")]),
    rule(
        "TESTSCFLAG",
        0,
        &[(F, "TestSetPage", ""), (F, "TestClearPage", "")],
    ),
    rule("PAGE_TYPE_OPS", 0, PAGE_TYPE),
    rule("TASK_PFA_TEST", 1, &[(F, "task_", "")]),
    rule("TASK_PFA_SET", 1, &[(F, "task_set_", "")]),
    rule("TASK_PFA_CLEAR", 1, &[(F, "task_clear_", "")]),
    rule("DEBUGGER_BOILERPLATE", 0, FUNCTION),
    rule("PCI_OP_READ", 0, &[(F, "pci_bus_read_config_", "")]),
    rule("PCI_OP_WRITE", 0, &[(F, "pci_bus_write_config_", "")]),
    rule("DEFINE_MUTEX", 0, VARIABLE),
    rule("DEFINE_RT_MUTEX", 0, VARIABLE),
    rule("DEFINE_SEMAPHORE", 0, VARIABLE),
    rule("DEFINE_SPINLOCK", 0, VARIABLE),
    rule("DEFINE_RAW_SPINLOCK", 0, VARIABLE),
    rule("DEFINE_RWLOCK", 0, VARIABLE),
    rule("DEFINE_SEQLOCK", 0, VARIABLE),
    rule("DEFINE_PERCPU_RWSEM", 0, VARIABLE),
    rule("DEFINE_STATIC_PERCPU_RWSEM", 0, VARIABLE),
    rule("DECLARE_RWSEM", 0, VARIABLE),
    rule("DECLARE_COMPLETION", 0, VARIABLE),
    rule("DECLARE_BITMAP", 0, VARIABLE),
    rule("LIST_HEAD", 0, VARIABLE),
    rule("HLIST_HEAD", 0, VARIABLE),
    rule("LLIST_HEAD", 0, VARIABLE),
    rule("PLIST_HEAD", 0, VARIABLE),
    rule("RADIX_TREE", 0, VARIABLE),
    rule("DEFINE_XARRAY", 0, VARIABLE),
    rule("DEFINE_XARRAY_FLAGS", 0, VARIABLE),
    rule("DEFINE_XARRAY_ALLOC", 0, VARIABLE),
    rule("DEFINE_XARRAY_ALLOC1", 0, VARIABLE),
    // Names that sources refer to, found by comparing with what compilers
    // record (see docs/defcheck.md). Symbols that only the build refers
    // to, such as `__param_<name>` or `__tpstrtab_<name>`, are left out.
    rule("COND_SYSCALL", 0, COND_SYSCALL),
    rule("COND_SYSCALL_COMPAT", 0, COND_SYSCALL_COMPAT),
    rule("ATTRIBUTE_GROUPS", 0, GROUPS),
    rule("BIN_ATTRIBUTE_GROUPS", 0, GROUPS),
    rule(
        "PMU_FORMAT_ATTR",
        0,
        &[(V, "format_attr_", ""), (F, "", "_show")],
    ),
    rule("DEFINE_UNCORE_FORMAT_ATTR", 0, &[(V, "format_attr_", "")]),
    rule("EVENT_ATTR_STR", 1, &[(V, "event_attr_", "")]),
    rule("EVENT_ATTR_STR_HYBRID", 1, &[(V, "event_attr_", "")]),
    rule("PMU_EVENT_ATTR_STRING", 1, VARIABLE),
    rule("BUFFER_FNS", 1, BUFFER_FNS),
    rule("TAS_BUFFER_FNS", 1, TAS_BUFFER_FNS),
    rule("LSM_HOOK", 2, &[(F, "bpf_lsm_", "")]),
    rule("DEFINE_BPF_ITER_FUNC", 0, &[(F, "bpf_iter_", "")]),
    rule("BTF_ID_LIST", 0, VARIABLE),
    rule("BTF_ID_LIST_SINGLE", 0, VARIABLE),
    rule("BTF_ID_LIST_GLOBAL", 0, VARIABLE),
    rule("BTF_ID_LIST_GLOBAL_SINGLE", 0, VARIABLE),
    rule("BTF_SET_START", 0, VARIABLE),
    rule("BTF_SET_START_GLOBAL", 0, VARIABLE),
    rule("BTF_SET8_START", 0, VARIABLE),
    rule("BTF_KFUNCS_START", 0, VARIABLE),
    // Entries and ends of such a list define nothing; knowing them keeps
    // `BTF_ID_UNUSED BTF_ID(func, f)` from reading as a function `BTF_ID`.
    rule("BTF_ID", 0, &[]),
    rule("BTF_ID_FLAGS", 0, &[]),
    rule("BTF_SET_END", 0, &[]),
    rule("BTF_SET_END_GLOBAL", 0, &[]),
    rule("BTF_SET8_END", 0, &[]),
    rule("BTF_KFUNCS_END", 0, &[]),
    rule("QUEUE_RO_ENTRY", 0, &[(V, "", "_entry")]),
    rule("QUEUE_RW_ENTRY", 0, &[(V, "", "_entry")]),
    rule("QUEUE_RW_LOAD_MODULE_ENTRY", 0, &[(V, "", "_entry")]),
    rule("SLAB_ATTR", 0, &[(V, "", "_attr")]),
    rule("SLAB_ATTR_RO", 0, &[(V, "", "_attr")]),
    rule("power_attr", 0, &[(V, "", "_attr")]),
    rule("power_attr_ro", 0, &[(V, "", "_attr")]),
    rule(
        "NETSTAT_ENTRY",
        0,
        &[(V, "dev_attr_", ""), (F, "", "_show")],
    ),
    rule("cpufreq_freq_attr_ro", 0, VARIABLE),
    rule("cpufreq_freq_attr_ro_perm", 0, VARIABLE),
    rule("cpufreq_freq_attr_rw", 0, VARIABLE),
    rule("cpufreq_freq_attr_wo", 0, VARIABLE),
    rule("define_one_global_ro", 0, VARIABLE),
    rule("define_one_global_rw", 0, VARIABLE),
    rule("I915_DECL_PW_DOMAINS", 0, VARIABLE),
    rule("DECLARE_RTL_COND", 0, &[(V, "", ""), (F, "", "_check")]),
    rule("DECLARE_TRANSPORT_CLASS", 0, VARIABLE),
    rule("DEF_PCI_AC_RET", 0, FUNCTION),
    rule("DEF_PCI_AC_NORET", 0, FUNCTION),
    rule("DRM_ENUM_NAME_FN", 0, FUNCTION),
    rule("kstrto_from_user", 0, FUNCTION),
    rule("define_dev_printk_level", 0, FUNCTION),
    rule("define_netdev_printk_level", 0, FUNCTION),
    rule("DEFINE_KFIFO", 0, VARIABLE),
    rule("DEFINE_PER_CPU", 1, VARIABLE),
    rule("DEFINE_PER_CPU_SHARED_ALIGNED", 1, VARIABLE),
    rule("DEFINE_PER_CPU_ALIGNED", 1, VARIABLE),
    rule("DEFINE_PER_CPU_PAGE_ALIGNED", 1, VARIABLE),
    rule("DEFINE_PER_CPU_READ_MOSTLY", 1, VARIABLE),
    rule("DEFINE_PER_CPU_DECRYPTED", 1, VARIABLE),
    rule("DEFINE_PER_CPU_FIRST", 1, VARIABLE),
    rule("DEFINE_EARLY_PER_CPU", 1, VARIABLE),
    rule("DEFINE_EARLY_PER_CPU_READ_MOSTLY", 1, VARIABLE),
    rule("DECLARE_WAIT_QUEUE_HEAD", 0, VARIABLE),
    rule("DECLARE_TASKLET", 0, VARIABLE),
    rule("DECLARE_WORK", 0, VARIABLE),
    rule("DECLARE_DELAYED_WORK", 0, VARIABLE),
    rule("DEFINE_HASHTABLE", 0, VARIABLE),
    rule("DEFINE_IDR", 0, VARIABLE),
    rule("DEFINE_IDA", 0, VARIABLE),
    rule("DEFINE_WD_CLASS", 0, VARIABLE),
    rule("DEFINE_WW_CLASS", 0, VARIABLE),
    rule("ATOMIC_NOTIFIER_HEAD", 0, VARIABLE),
    rule("RAW_NOTIFIER_HEAD", 0, VARIABLE),
    rule("BLOCKING_NOTIFIER_HEAD", 0, VARIABLE),
    rule("SRCU_NOTIFIER_HEAD", 0, VARIABLE),
    rule("DECLARE_FAULT_ATTR", 0, VARIABLE),
    rule("DEFINE_RATELIMIT_STATE", 0, VARIABLE),
    rule("DEFINE_TIMER", 0, VARIABLE),
    rule("DEFINE_SRCU", 0, VARIABLE),
    rule("DEFINE_STATIC_SRCU", 0, VARIABLE),
    rule("DEFINE_STATIC_KEY_TRUE", 0, VARIABLE),
    rule("DEFINE_STATIC_KEY_FALSE", 0, VARIABLE),
    rule("DEFINE_STATIC_KEY_TRUE_RO", 0, VARIABLE),
    rule("DEFINE_STATIC_KEY_FALSE_RO", 0, VARIABLE),
    rule("DEFINE_STATIC_KEY_MAYBE", 1, VARIABLE),
    rule("SIMPLE_DEV_PM_OPS", 0, VARIABLE),
    rule("UNIVERSAL_DEV_PM_OPS", 0, VARIABLE),
    rule("DEFINE_SIMPLE_DEV_PM_OPS", 0, VARIABLE),
    rule("DEFINE_RUNTIME_DEV_PM_OPS", 0, VARIABLE),
    rule("DEFINE_NOIRQ_DEV_PM_OPS", 0, VARIABLE),
    rule("ACPI_GLOBAL", 1, VARIABLE),
    rule("ACPI_INIT_GLOBAL", 1, VARIABLE),
    rule("__ETHTOOL_DECLARE_LINK_MODE_MASK", 0, VARIABLE),
    rule("DEVICE_ATTR", 0, DEV_ATTR),
    rule("DEVICE_ATTR_RW", 0, DEV_ATTR),
    rule("DEVICE_ATTR_RO", 0, DEV_ATTR),
    rule("DEVICE_ATTR_WO", 0, DEV_ATTR),
    rule("DEVICE_ATTR_ADMIN_RW", 0, DEV_ATTR),
    rule("DEVICE_ATTR_ADMIN_RO", 0, DEV_ATTR),
    rule("DEVICE_INT_ATTR", 0, DEV_ATTR),
    rule("DEVICE_ULONG_ATTR", 0, DEV_ATTR),
    rule("DEVICE_BOOL_ATTR", 0, DEV_ATTR),
    rule("DRIVER_ATTR_RW", 0, DRIVER_ATTR),
    rule("DRIVER_ATTR_RO", 0, DRIVER_ATTR),
    rule("DRIVER_ATTR_WO", 0, DRIVER_ATTR),
    rule("CLASS_ATTR_RW", 0, CLASS_ATTR),
    rule("CLASS_ATTR_RO", 0, CLASS_ATTR),
    rule("CLASS_ATTR_WO", 0, CLASS_ATTR),
    rule("BUS_ATTR_RW", 0, BUS_ATTR),
    rule("BUS_ATTR_RO", 0, BUS_ATTR),
    rule("BUS_ATTR_WO", 0, BUS_ATTR),
    rule("BIN_ATTR", 0, BIN_ATTR),
    rule("BIN_ATTR_RW", 0, BIN_ATTR),
    rule("BIN_ATTR_RO", 0, BIN_ATTR),
    rule("BIN_ATTR_WO", 0, BIN_ATTR),
    rule("BIN_ATTR_ADMIN_RW", 0, BIN_ATTR),
    rule("BIN_ATTR_ADMIN_RO", 0, BIN_ATTR),
    rule("SENSOR_DEVICE_ATTR", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_RW", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_RO", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_WO", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_2", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_2_RW", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_2_RO", 0, SENSOR_ATTR),
    rule("SENSOR_DEVICE_ATTR_2_WO", 0, SENSOR_ATTR),
    rule("DEFINE_SHOW_ATTRIBUTE", 0, FOPS),
    rule("DEFINE_SHOW_STORE_ATTRIBUTE", 0, FOPS),
    rule("DEFINE_SEQ_ATTRIBUTE", 0, FOPS),
    rule(
        "DEFINE_PROC_SHOW_ATTRIBUTE",
        0,
        &[(V, "", "_proc_ops"), (F, "", "_open")],
    ),
    rule("DEFINE_SIMPLE_ATTRIBUTE", 0, FOPS_NAMED),
    rule("DEFINE_DEBUGFS_ATTRIBUTE", 0, FOPS_NAMED),
    rule("DEFINE_DEBUGFS_ATTRIBUTE_SIGNED", 0, FOPS_NAMED),
    rule("DEFINE_MIN_HEAP", 1, STRUCT),
    rule("FTRACE_ENTRY", 1, STRUCT),
    rule("FTRACE_ENTRY_REG", 1, STRUCT),
    rule("FTRACE_ENTRY_DUP", 1, STRUCT),
    rule("FTRACE_ENTRY_PACKED", 1, STRUCT),
];

/// Assembly macros that start a symbol named by their first argument.
pub const ASM_RULES: &[Rule] = &[
    rule("ENTRY", 0, FUNCTION),
    rule("_GLOBAL", 0, FUNCTION),
    rule("_GLOBAL_TOC", 0, FUNCTION),
    rule("_KPROBE", 0, FUNCTION),
    rule("SYM_FUNC_START*", 0, FUNCTION),
    rule("SYM_TYPED_FUNC_START", 0, FUNCTION),
    rule("SYM_FUNC_ALIAS*", 0, FUNCTION),
    rule("SYM_CODE_START*", 0, FUNCTION),
    rule("SYM_INNER_LABEL*", 0, LABEL),
    rule("SYM_START", 0, LABEL),
    rule("SYM_ENTRY", 0, LABEL),
    rule("SYM_DATA_START*", 0, VARIABLE),
    rule("SYM_DATA", 0, VARIABLE),
    rule("SYM_DATA_LOCAL", 0, VARIABLE),
    rule("OPAL_CALL", 0, FUNCTION),
];

pub fn find(rules: &'static [Rule], name: &[u8]) -> Option<&'static Rule> {
    rules.iter().find(|rule| {
        if let Some(stem) = rule.name.strip_suffix('#') {
            name.len() == stem.len() + 1
                && name.starts_with(stem.as_bytes())
                && name[stem.len()].is_ascii_digit()
        } else if let Some(stem) = rule.name.strip_suffix('*') {
            name.starts_with(stem.as_bytes())
        } else {
            rule.name.as_bytes() == name
        }
    })
}

/// Attributes and type operators that take parentheses and can stand before
/// a declarator, where they must not be read as the declared function.
pub fn paren_attribute(name: &[u8]) -> bool {
    matches!(
        name,
        b"__attribute__"
            | b"__attribute"
            | b"__declspec"
            | b"__printf"
            | b"__scanf"
            | b"__section"
            | b"__alias"
            | b"__aligned"
            | b"__aligned_largest"
            | b"__alloc_size"
            | b"__realloc_size"
            | b"__diagnose_as"
            | b"__nonnull"
            | b"__no_sanitize"
            | b"__btf_decl_tag"
            | b"__exit_call"
            | b"__typeof__"
            | b"__typeof"
            | b"typeof"
            | b"typeof_unqual"
            | b"__typeof_unqual__"
            | b"_Alignas"
            | b"alignas"
            | b"_Atomic"
            | b"asm"
            | b"__asm__"
            | b"__asm"
            | b"__asmeq"
            | b"__counted_by"
            | b"__counted_by_le"
            | b"__counted_by_be"
            | b"__assume_aligned"
            | b"__releases"
            | b"__acquires"
            | b"__must_hold"
            | b"__acquires_shared"
            | b"__releases_shared"
            | b"__cond_lock"
            | b"__deprecated_msg"
            | b"__weak_alias"
            | b"__strong_alias"
            | b"__no_kasan_or_inline_attr"
            | b"__vector_size__"
            | b"__mode__"
    )
}

/// Specifiers that say nothing about the type. A statement made only of
/// these followed by `NAME(…)` is a macro invocation, not a function.
pub fn specifier(name: &[u8]) -> bool {
    matches!(
        name,
        b"static"
            | b"extern"
            | b"inline"
            | b"__inline"
            | b"__inline__"
            | b"__always_inline"
            | b"noinline"
            | b"notrace"
            | b"const"
            | b"volatile"
            | b"__init"
            | b"__exit"
            | b"__cold"
            | b"__weak"
            | b"__visible"
            | b"__maybe_unused"
            | b"__used"
            | b"__ref"
            | b"__meminit"
            | b"__sched"
            | b"noinstr"
            | b"__cpuidle"
            | b"__noreturn"
            | b"__must_check"
            | b"__pure"
            | b"__latent_entropy"
            | b"__always_unused"
            | b"__init_or_module"
            | b"__extension__"
            | b"register"
            | b"_Thread_local"
            | b"__thread"
            | b"STATIC"
    )
}

/// Attributes without parentheses that follow a declared name or an
/// aggregate tag, where they must not be read as the name.
pub fn bare_attribute(name: &[u8]) -> bool {
    matches!(
        name,
        b"__read_mostly"
            | b"__ro_after_init"
            | b"__initdata"
            | b"__initconst"
            | b"__exitdata"
            | b"__exitconst"
            | b"__refdata"
            | b"__refconst"
            | b"__meminitdata"
            | b"__meminitconst"
            | b"__initdata_or_module"
            | b"__initconst_or_module"
            | b"__initdata_memblock"
            | b"__initdata_or_meminfo"
            | b"__initdata_or_acpilib"
            | b"__cacheline_aligned"
            | b"____cacheline_aligned"
            | b"__cacheline_aligned_in_smp"
            | b"____cacheline_aligned_in_smp"
            | b"____cacheline_internodealigned_in_smp"
            | b"__page_aligned_bss"
            | b"__page_aligned_data"
            | b"__maybe_unused"
            | b"__always_unused"
            | b"__used"
            | b"__unused"
            | b"__packed"
            | b"__visible"
            | b"__weak"
            | b"__nosavedata"
            | b"__randomize_layout"
            | b"__no_randomize_layout"
            | b"__designated_init"
            | b"__bss_decrypted"
            | b"__lock_aligned"
            | b"__read_only"
            | b"__ro_after_init_or_module"
            | b"__mark_initdata"
            | b"__noinitretpoline"
            | b"__nonstring"
            | b"__section_noinit"
            | b"__kprobes"
            | b"__initdata_refok"
            | b"__cpuinitdata"
            | b"__devinitdata"
            | b"__devinitconst"
            | b"__ALIGNED__"
            | b"__attribute_const__"
            | b"__mmuconst"
            | b"__initbss"
            | b"__weak_symbol"
    )
}

/// Type qualifiers and sparse annotations, which stand between a type and
/// a name without being either.
pub fn qualifier(name: &[u8]) -> bool {
    matches!(
        name,
        b"const"
            | b"volatile"
            | b"restrict"
            | b"__restrict"
            | b"__restrict__"
            | b"__const"
            | b"__volatile__"
            | b"__rcu"
            | b"__percpu"
            | b"__user"
            | b"__kernel"
            | b"__iomem"
            | b"__force"
            | b"__nocast"
            | b"__bitwise"
            | b"__safe"
            | b"__private"
            | b"__signed__"
            | b"__signed"
    )
}

/// Keywords that make up a built-in type.
pub fn primitive(name: &[u8]) -> bool {
    matches!(
        name,
        b"void"
            | b"char"
            | b"short"
            | b"int"
            | b"long"
            | b"float"
            | b"double"
            | b"signed"
            | b"unsigned"
            | b"_Bool"
            | b"__int128"
    )
}

/// Keywords that cannot name a function or a variable.
pub fn keyword(name: &[u8]) -> bool {
    matches!(
        name,
        b"void"
            | b"char"
            | b"short"
            | b"int"
            | b"long"
            | b"float"
            | b"double"
            | b"signed"
            | b"unsigned"
            | b"_Bool"
            | b"struct"
            | b"union"
            | b"enum"
            | b"const"
            | b"volatile"
            | b"restrict"
            | b"static"
            | b"extern"
            | b"inline"
            | b"register"
            | b"auto"
            | b"typedef"
            | b"sizeof"
            | b"if"
            | b"else"
            | b"for"
            | b"while"
            | b"do"
            | b"switch"
            | b"case"
            | b"default"
            | b"return"
            | b"goto"
            | b"break"
            | b"continue"
    )
}
