//! Expected results, written by hand, for syntax that a lexical scanner
//! gets wrong easily.

use kex_scan::{Language, scan};

/// Scans `src` and lists `line kind name` with ` if <condition>` appended
/// when the definition is conditional.
fn defs(language: Language, src: &str) -> Vec<String> {
    let result = scan(language, src.as_bytes());
    result
        .defs
        .iter()
        .map(|def| {
            let cond = &result.conds[def.cond as usize];
            let tail = if cond.is_empty() {
                String::new()
            } else {
                format!(" if {cond}")
            };
            format!("{} {} {}{tail}", def.line, def.kind.as_str(), def.name)
        })
        .collect()
}

fn c(src: &str) -> Vec<String> {
    defs(Language::C, src)
}

#[test]
fn plain_functions_and_prototypes() {
    let src = "\
static int helper(int a);
int helper(int a)
{
	return a;
}
extern long other(void);
static inline struct foo *get_foo(struct bar *b) { return b->foo; }
unsigned long long
wide(void)
{
	return 0;
}
";
    assert_eq!(
        c(src),
        ["2 function helper", "7 function get_foo", "9 function wide"]
    );
}

#[test]
fn attributes_around_functions() {
    let src = "\
static __always_inline __must_check int checked(void) { return 0; }
__printf(1, 2) void log_it(const char *fmt, ...) { }
static void __init __attribute__((unused)) setup(void) { }
__attribute__((noreturn)) void die(void) { }
void unlock(struct rq *rq) __releases(rq->lock) { }
asmlinkage __visible void __sched schedule(void)
{
}
static noinline_for_stack long annotated(void) __must_hold(&lock) __cold
{
}
";
    assert_eq!(
        c(src),
        [
            "1 function checked",
            "2 function log_it",
            "3 function setup",
            "4 function die",
            "5 function unlock",
            "6 function schedule",
            "9 function annotated",
        ]
    );
}

#[test]
fn syscall_macros_generate_their_wrappers() {
    let src = "\
SYSCALL_DEFINE3(open, const char __user *, filename, int, flags, umode_t, mode)
{
	return do_sys_open(AT_FDCWD, filename, flags, mode);
}
COMPAT_SYSCALL_DEFINE1(sysinfo, struct compat_sysinfo __user *, info)
{
}
";
    let found = c(src);
    for name in [
        "sys_open",
        "__x64_sys_open",
        "__arm64_sys_open",
        "__do_sys_open",
        "__se_sys_open",
    ] {
        assert!(
            found.contains(&format!("1 function {name}")),
            "{name} in {found:?}"
        );
    }
    assert!(found.contains(&"5 function compat_sys_sysinfo".to_string()));
    assert!(
        !found
            .iter()
            .any(|d| d.contains("SYSCALL_DEFINE") || d.contains("do_sys_open "))
    );
    assert_eq!(found.len(), 7 + 6);
}

#[test]
fn definition_macros_from_the_rule_table() {
    let src = "\
static DEFINE_MUTEX(big_lock);
DEFINE_PER_CPU(struct rq, runqueues);
static __cacheline_aligned_in_smp DEFINE_SPINLOCK(pidmap_lock);
LIST_HEAD(all_things);
static DEVICE_ATTR_RO(vendor);
BPF_CALL_2(bpf_thing, u64, a, u64, b)
{
	return 0;
}
DEFINE_IDTENTRY_SYSVEC(sysvec_thermal)
{
}
DECLARE_BITMAP(used_ids, 64);
typedef DECLARE_BITMAP(mask_t, 8);
EXPORT_SYMBOL(all_things);
module_init(start);
";
    assert_eq!(
        c(src),
        [
            "1 variable big_lock",
            "2 variable runqueues",
            "3 variable pidmap_lock",
            "4 variable all_things",
            "5 variable dev_attr_vendor",
            "6 function bpf_thing",
            "10 function sysvec_thermal",
            "13 variable used_ids",
            "14 typedef mask_t",
        ]
    );
}

#[test]
fn trace_events_generate_functions_structs_and_variables() {
    let src = "\
TRACE_EVENT(sched_switch,
	TP_PROTO(bool preempt),
	TP_ARGS(preempt),
	TP_STRUCT__entry(__field(int, x)),
	TP_fast_assign(__entry->x = 1;),
	TP_printk(\"%d\", __entry->x)
);
DEFINE_EVENT(sched_wakeup_template, sched_waking,
	TP_PROTO(struct task_struct *p),
	TP_ARGS(p));
";
    let found = c(src);
    for expected in [
        "1 function trace_sched_switch",
        "1 function __traceiter_sched_switch",
        "1 function perf_trace_sched_switch",
        "1 struct trace_event_raw_sched_switch",
        "1 variable __tracepoint_sched_switch",
        "8 function trace_sched_waking",
        "8 variable event_sched_waking",
    ] {
        assert!(
            found.contains(&expected.to_string()),
            "{expected} in {found:?}"
        );
    }
    assert!(!found.iter().any(|d| d.contains("sched_wakeup_template")));
}

#[test]
fn macro_invocations_without_semicolon_do_not_hide_what_follows() {
    let src = "\
EXPORT_SYMBOL(first)
static int second(void)
{
	return 0;
}
MODULE_LICENSE(\"GPL\")
MODULE_AUTHOR(\"x\")
int third = 3;
SEC(\"xdp\")
int prog(struct xdp_md *ctx)
{
	return 0;
}
";
    assert_eq!(
        c(src),
        ["2 function second", "8 variable third", "10 function prog"]
    );
}

#[test]
fn macros_with_a_body_and_no_rule_define_nothing() {
    let src = "\
FIXTURE_SETUP(thing)
{
	int local;
}
static int FNAME(walk)(struct x *w)
{
}
int after;
";
    let result = scan(Language::C, src.as_bytes());
    assert_eq!(c(src), ["8 variable after"]);
    assert_eq!(result.health.unknown_macros, ["FIXTURE_SETUP", "FNAME"]);
}

#[test]
fn function_pointers() {
    let src = "\
static int (*handler)(int irq, void *dev);
void (*signal_hook(int sig, void (*fn)(int)))(int);
static bool (*const ops[])(struct file *, char *) = {
	first,
};
typedef int (*cmp_fn)(const void *, const void *);
typedef void (callback_t)(void *data);
typedef int plain_fn(int);
typedef __printf(2, 3) void (*print_fn)(void *, const char *, ...);
int (*resolve(int which))(void)
{
	return 0;
}
char (*rows)[16];
";
    assert_eq!(
        c(src),
        [
            "1 variable handler",
            "3 variable ops",
            "6 typedef cmp_fn",
            "7 typedef callback_t",
            "8 typedef plain_fn",
            "9 typedef print_fn",
            "10 function resolve",
            "14 variable rows",
        ]
    );
}

#[test]
fn aggregates_typedefs_and_their_declarators() {
    let src = "\
struct point {
	int x, y;
	struct { int a; } inner;
	union tagged { int i; long l; } u;
	enum color { RED, GREEN = 2, BLUE } c;
};
struct forward;
typedef struct { int v; } atomic_like_t, *atomic_like_p;
typedef struct node node_t;
union word { char b[8]; long l; } scratch, *cursor;
struct __packed wire { u8 a; };
struct aligned_thing { int a; } __packed __aligned(8);
enum { ANON_A, ANON_B };
__extension__ typedef unsigned long long big_t;
typedef unsigned int __bitwise gfp_t;
typedef DARRAY(u64) darray_u64;
typedef typeof(unsigned long [4]) four_t;
";
    assert_eq!(
        c(src),
        [
            "1 struct point",
            "4 union tagged",
            "5 enum color",
            "5 enumerator BLUE",
            "5 enumerator GREEN",
            "5 enumerator RED",
            "8 typedef atomic_like_p",
            "8 typedef atomic_like_t",
            "9 typedef node_t",
            "10 variable cursor",
            "10 variable scratch",
            "10 union word",
            "11 struct wire",
            "12 struct aligned_thing",
            "13 enumerator ANON_A",
            "13 enumerator ANON_B",
            "14 typedef big_t",
            "15 typedef gfp_t",
            "16 typedef darray_u64",
            "17 typedef four_t",
        ]
    );
}

#[test]
fn variables() {
    let src = "\
int counter;
static unsigned long flags __read_mostly = 1;
static struct pernet_operations ops __net_initdata = {
	.init = start,
};
static unsigned long bitmap[BITS_TO_LONGS(MAX)];
static pte_t table[PAGE_SIZE / sizeof(pte_t)] __page_aligned_bss;
const char *const names[] = { \"a\", \"b\" };
static int first = 1, *second, third[3];
struct rq *this_rq __percpu;
static struct page_reporting_dev_info __rcu *pr_dev_info __read_mostly;
extern int declared_only;
extern struct { char e[32]; } hypercall_page[];
static atomic_t serial = ATOMIC_INIT(0);
static const struct file_operations fops;
static const struct file_operations fops = {
	.open = open_it,
};
static int tentative_only;
struct list_head;
";
    assert_eq!(
        c(src),
        [
            "1 variable counter",
            "2 variable flags",
            "3 variable ops",
            "6 variable bitmap",
            "7 variable table",
            "8 variable names",
            "9 variable first",
            "9 variable second",
            "9 variable third",
            "10 variable this_rq",
            "11 variable pr_dev_info",
            "14 variable serial",
            "16 variable fops",
            "19 variable tentative_only",
        ]
    );
}

#[test]
fn macros_and_line_numbers_after_continuations() {
    let src = "\
#define SIMPLE 1
#define MULTI(a, b)	\\
	do {		\\
		(a) = (b);	\\
	} while (0)
#  define INDENTED
int after_macro;
#define WITH_COMMENT /* spans
   two lines */ 2
int after_comment;
#undef SIMPLE
";
    assert_eq!(
        c(src),
        [
            "1 macro SIMPLE",
            "2 macro MULTI",
            "6 macro INDENTED",
            "7 variable after_macro",
            "8 macro WITH_COMMENT",
            "10 variable after_comment",
        ]
    );
}

#[test]
fn conditions_follow_the_if_stack() {
    let src = "\
#ifndef _LINUX_THING_H
#define _LINUX_THING_H
#ifdef CONFIG_SMP
int smp_only;
#elif defined(CONFIG_UP) || IS_ENABLED(CONFIG_TINY)
int up_or_tiny;
#else
int neither;
#endif
#if IS_ENABLED(CONFIG_A)
# ifndef CONFIG_B
int a_not_b;
# endif
#endif
#if defined CONFIG_C && \\
    CONFIG_NR > 4 /* big */
int c_big;
#endif
int always;
#endif /* _LINUX_THING_H */
";
    assert_eq!(
        c(src),
        [
            "2 macro _LINUX_THING_H",
            "4 variable smp_only if defined(CONFIG_SMP)",
            "6 variable up_or_tiny if !defined(CONFIG_SMP) && (defined(CONFIG_UP) || IS_ENABLED(CONFIG_TINY))",
            "8 variable neither if !defined(CONFIG_SMP) && !(defined(CONFIG_UP) || IS_ENABLED(CONFIG_TINY))",
            "12 variable a_not_b if IS_ENABLED(CONFIG_A) && !defined(CONFIG_B)",
            "17 variable c_big if defined(CONFIG_C) && CONFIG_NR > 4",
            "19 variable always",
        ]
    );
}

#[test]
fn a_leading_ifndef_that_is_not_a_guard_is_a_condition() {
    let src = "\
#ifndef CONFIG_X
int without_x;
#endif
";
    assert_eq!(c(src), ["2 variable without_x if !defined(CONFIG_X)"]);
}

#[test]
fn definitions_split_by_conditionals() {
    let src = "\
#ifdef CONFIG_A
int split(int a)
#else
int split(int a, int b)
#endif
{
	return a;
}
#ifdef CONFIG_B
static
#endif
int maybe_static(void)
{
	return 0;
}
#ifdef CONFIG_C
void opened_twice(int a) {
#else
void opened_twice(void) {
#endif
	work();
}
struct conditional_members {
#ifdef CONFIG_D
	int d;
#endif
	int always;
};
static const struct ops table = {
#ifdef CONFIG_E
	.e = 1,
#endif
};
int after_all;
";
    assert_eq!(
        c(src),
        [
            "2 function split if defined(CONFIG_A)",
            "4 function split if !defined(CONFIG_A)",
            "12 function maybe_static",
            "17 function opened_twice if defined(CONFIG_C)",
            "19 function opened_twice if !defined(CONFIG_C)",
            "23 struct conditional_members",
            "29 variable table",
            "34 variable after_all",
        ]
    );
}

#[test]
fn braces_inside_conditionals_keep_their_balance() {
    let src = "\
void first(void)
{
#ifdef CONFIG_A
	if (a) {
#else
	if (b) {
#endif
		work();
	}
#if 0
	broken {{{
#endif
#ifdef CONFIG_B
	while (x) {
#endif
		step();
#ifdef CONFIG_B
	}
#endif
}
int second;
";
    let result = scan(Language::C, src.as_bytes());
    assert_eq!(c(src), ["1 function first", "21 variable second"]);
    assert_eq!(result.health.unclosed, 0);
    assert_eq!(result.health.stray_close, 0);
}

#[test]
fn enumerators_under_conditionals_and_from_macros() {
    let src = "\
enum zone_type {
#ifdef CONFIG_ZONE_DMA
	ZONE_DMA,
#endif
	ZONE_NORMAL = 1 << 2,
	ZONE_COUNT = __MAX(ZONE_NORMAL, 3),
	GENERATED(names)
	__NR_ZONES
};
";
    assert_eq!(
        c(src),
        [
            "1 enum zone_type",
            "3 enumerator ZONE_DMA if defined(CONFIG_ZONE_DMA)",
            "5 enumerator ZONE_NORMAL",
            "6 enumerator ZONE_COUNT",
        ]
    );
}

#[test]
fn bodies_are_skipped_except_for_local_types_and_macros() {
    let src = "\
int outer(void)
{
	struct local { int a; } v = { 1 };
	enum state { IDLE, BUSY };
	static int hidden;
	struct point p = (struct point){ .x = 1 };
	int inner(int);
#define IN_BODY 1
	if (v.a) { return sizeof(struct other); }
	return 0;
}
";
    assert_eq!(
        c(src),
        [
            "1 function outer",
            "3 struct local",
            "4 enum state",
            "4 enumerator BUSY",
            "4 enumerator IDLE",
            "8 macro IN_BODY",
        ]
    );
}

#[test]
fn comments_and_literals_hide_their_contents() {
    let src = "\
/* int in_comment; { */
// int in_line_comment; {
const char *text = \"int in_string; { /* \\\" */\";
char brace = '{', quote = '\\'';
int real; /* } */
#define STR \"//\" /* not a comment start inside the string */
int after;
";
    assert_eq!(
        c(src),
        [
            "3 variable text",
            "4 variable brace",
            "4 variable quote",
            "5 variable real",
            "6 macro STR",
            "7 variable after",
        ]
    );
}

#[test]
fn assembly_only_parts_of_headers_are_not_read_as_c() {
    let src = "\
#ifdef __ASSEMBLY__
.macro SAVE_ALL
	pushq %rax
.endm
#define ASM_ONLY 1
#else
struct c_only { int a; };
#endif
#ifndef __ASSEMBLY__
int c_var;
#else
	movl $1, %eax
#endif
int both;
";
    assert_eq!(
        c(src),
        [
            "5 macro ASM_ONLY if defined(__ASSEMBLY__)",
            "7 struct c_only if !defined(__ASSEMBLY__)",
            "10 variable c_var if !defined(__ASSEMBLY__)",
            "14 variable both",
        ]
    );
}

#[test]
fn extern_c_blocks_do_not_nest_declarations() {
    let src = "\
#ifdef __cplusplus
extern \"C\" {
#endif
int inside(void) { return 0; }
#ifdef __cplusplus
}
#endif
int outside;
";
    assert_eq!(c(src), ["4 function inside", "8 variable outside"]);
}

#[test]
fn assembly_sources() {
    let src = "\
#include <linux/linkage.h>
#define FRAME 16
SYM_FUNC_START(memcpy_fast)
	movq %rdi, %rax
.Llocal:
1:	ret
SYM_FUNC_END(memcpy_fast)
#ifdef CONFIG_X86_64
SYM_CODE_START_LOCAL(early_handler)
SYM_INNER_LABEL(handler_inner, SYM_L_GLOBAL)
#endif
SYM_DATA_START(page_table)
plain_label:
	.quad 0	# don't trip on this apostrophe
_GLOBAL(ppc_entry)
";
    assert_eq!(
        defs(Language::Assembly, src),
        [
            "2 macro FRAME",
            "3 function memcpy_fast",
            "9 function early_handler if defined(CONFIG_X86_64)",
            "10 label handler_inner if defined(CONFIG_X86_64)",
            "12 variable page_table",
            "13 label plain_label",
            "15 function ppc_entry",
        ]
    );
}

#[test]
fn unbalanced_conditionals_are_reported() {
    let src = "\
#endif
#if A
#else
#ifdef B
int x;
";
    let result = scan(Language::C, src.as_bytes());
    let found: Vec<_> = result
        .health
        .unbalanced
        .iter()
        .map(|u| (u.line, u.directive))
        .collect();
    assert_eq!(found, [(1, "endif"), (2, "if"), (4, "if")]);
    assert_eq!(c(src), ["5 variable x if !A && defined(B)"]);
}

#[test]
fn includes_are_recorded_with_their_condition() {
    let src = "\
#include <linux/sched.h>
#ifdef CONFIG_X
# include \"local.h\"
#endif
#include MACRO_PATH
";
    let result = scan(Language::C, src.as_bytes());
    let found: Vec<_> = result
        .includes
        .iter()
        .map(|i| {
            (
                i.line,
                i.path.as_str(),
                i.system,
                result.conds[i.cond as usize].as_str(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (1, "linux/sched.h", true, ""),
            (3, "local.h", false, "defined(CONFIG_X)")
        ]
    );
}

#[test]
fn identifiers_are_the_lexical_references() {
    let src = "\
#include <linux/skip.h>
#define TWICE(x) ((x) + (x)) /* comment_word */
int value = TWICE(other) + sizeof(\"string_word\");
";
    let mut found = Vec::new();
    kex_scan::lex::identifiers(src.as_bytes(), |line, name| {
        found.push((line, String::from_utf8_lossy(name).into_owned()));
    });
    let names: Vec<_> = found
        .iter()
        .map(|(line, name)| format!("{line}:{name}"))
        .collect();
    assert_eq!(
        names,
        [
            "2:TWICE", "2:x", "2:x", "2:x", "3:int", "3:value", "3:TWICE", "3:other", "3:sizeof"
        ]
    );
}

/// Every prefix of a source that uses each construct above must scan
/// without panicking, whatever state the cut leaves the scanner in.
#[test]
fn truncated_and_damaged_input_never_panics() {
    let src = "\
#ifndef G
#define G
#if defined(A) && (B > 1 ? 2 : 3)
typedef int (*fn_t)(struct x *, ...);
SYSCALL_DEFINE2(name, int, a, char __user *, b) { if (a) { return '}'; } }
#elif C
static struct s { enum e { E1, E2 = (1 << 2), } e; } v[] = { { E1 }, };
#else
int f(void) __attribute__((x)) { return \"\\\"{\"[0]; }
#endif
DEFINE_PER_CPU(int, n) = 0; /* c */ // d
#endif
";
    let bytes = src.as_bytes();
    for end in 0..=bytes.len() {
        scan(Language::C, &bytes[..end]);
        scan(Language::Assembly, &bytes[..end]);
        scan(Language::C, &bytes[bytes.len() - end..]);
    }
    let mut damaged = bytes.to_vec();
    for at in 0..damaged.len() {
        let saved = damaged[at];
        for replacement in [
            b'{', b'}', b'(', b')', b'#', b'\n', b'"', b'\'', b'\\', 0xff,
        ] {
            damaged[at] = replacement;
            scan(Language::C, &damaged);
        }
        damaged[at] = saved;
    }
}

#[test]
fn string_literals_continue_across_lines() {
    let src = "\
void f(void)
{
	call(\"{ \\\"a\\\": 1, \\
	       \\\"b\\\": 2 }\");
}
int after;
";
    let result = scan(Language::C, src.as_bytes());
    assert_eq!(c(src), ["1 function f", "6 variable after"]);
    assert_eq!(result.health.unclosed, 0);
}

#[test]
fn macros_that_wrap_a_known_macro_define_the_same_names() {
    // As in fs/xfs/xfs_trace.h: the file's own macro hands its parameter
    // to DEFINE_EVENT as the name.
    let src = "\
#define DEFINE_INODE_EVENT(name) \\
DEFINE_EVENT(xfs_inode_class, name, \\
	TP_PROTO(struct xfs_inode *ip), \\
	TP_ARGS(ip))
DEFINE_INODE_EVENT(xfs_irele);
#define LOCAL_LIST(type, list) static LIST_HEAD(list)
LOCAL_LIST(int, pending);
#define NOT_A_NAME(x) LIST_HEAD(fixed_##x)
NOT_A_NAME(y);
#define OTHER(x) helper(x)
OTHER(z);
";
    let found = c(src);
    for expected in [
        "5 function trace_xfs_irele",
        "5 variable __tracepoint_xfs_irele",
        "7 variable pending",
    ] {
        assert!(found.iter().any(|d| d == expected), "{expected}: {found:?}");
    }
    assert!(!found.iter().any(|d| d.ends_with(" y") || d.ends_with(" z")));
}

#[test]
fn names_that_sources_refer_to_come_from_their_macros() {
    let src = "\
COND_SYSCALL(io_setup);
ATTRIBUTE_GROUPS(uncore_alias);
BUFFER_FNS(Uptodate, uptodate)
PMU_FORMAT_ATTR(event, \"config:0-7\");
LSM_HOOK(int, 0, binder_set_context_mgr, const struct cred *mgr)
";
    let found = c(src);
    for expected in [
        "1 function sys_io_setup",
        "1 function __x64_sys_io_setup",
        "2 variable uncore_alias_groups",
        "2 variable uncore_alias_group",
        "3 function buffer_uptodate",
        "3 function set_buffer_uptodate",
        "4 variable format_attr_event",
        "5 function bpf_lsm_binder_set_context_mgr",
    ] {
        assert!(found.iter().any(|d| d == expected), "{expected}: {found:?}");
    }
}

#[test]
fn id_lists_do_not_hide_what_follows_them() {
    // As in kernel/bpf/verifier.c and net/core/xdp.c.
    let src = "\
BTF_SET_START(btf_id_deny)
BTF_ID_UNUSED
#ifdef CONFIG_SMP
BTF_ID(func, migrate_disable)
#endif
BTF_SET_END(btf_id_deny)

static bool can_be_sleepable(struct bpf_prog *prog)
{
	return true;
}

BTF_KFUNCS_START(ids)
XDP_METADATA_KFUNC_xxx
BTF_KFUNCS_END(ids)

static const struct btf_kfunc_id_set kfunc_set = {
	.owner = THIS_MODULE,
};
";
    assert_eq!(
        c(src),
        [
            "1 variable btf_id_deny",
            "8 function can_be_sleepable",
            "13 variable ids",
            "17 variable kfunc_set",
        ]
    );
}

#[test]
fn a_macro_can_hold_the_members_of_a_struct() {
    // As in include/crypto/acompress.h.
    let src = "\
#define COMP_ALG_COMMON {		\\
	struct crypto_alg base;		\\
}
struct comp_alg_common COMP_ALG_COMMON;
struct other VALUE;
";
    assert_eq!(
        c(src),
        [
            "1 macro COMP_ALG_COMMON",
            "4 struct comp_alg_common",
            "5 variable VALUE",
        ]
    );
}

#[test]
fn syntax_that_a_review_found_misread() {
    // `_Atomic(…)` is the whole type, as `typeof(…)` is.
    assert_eq!(c("_Atomic(int) counter;\n"), ["1 variable counter"]);
    // An empty branch does not decide what the brace opens.
    let src = "\
#ifdef A
#else
int late(void)
#endif
{
	int local;
}
";
    let found = c(src);
    assert!(
        found.iter().any(|d| d.contains("function late")),
        "{found:?}"
    );
    assert!(!found.iter().any(|d| d.contains("local")), "{found:?}");
    // An attribute is not a tag, and one with parentheses keeps the tag.
    let src = "\
void f(void)
{
	struct __packed { int a; } anonymous;
	struct padded __aligned(8) { int b; } named;
}
";
    assert_eq!(c(src), ["1 function f", "4 struct padded"]);
    // A comment continued over a line that ends in CR LF hides the next line.
    assert_eq!(
        c("// note \\\r\nint hidden;\r\nint seen;\r\n"),
        ["3 variable seen"]
    );
}
