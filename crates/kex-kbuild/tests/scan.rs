//! Kbuild constructs, each checked against the condition a reader of the
//! Makefile would write down by hand.

use kex_kbuild::check::{Known, built_sources, check};
use kex_kbuild::{Arch, Config, Index, Tree, scan};

/// A tree in which every listed file exists and the given ones have text.
/// The architecture Makefiles and a Kconfig declaring the symbol types are
/// added unless the test brings its own.
fn tree(files: &[(&str, &str)]) -> Tree {
    let mut all: Vec<(String, String)> = files
        .iter()
        .map(|(path, text)| (path.to_string(), text.to_string()))
        .collect();
    let kconfig = "\
config NET\n\tbool \"net\"\nconfig SMP\n\tbool\nconfig A\n\tbool\nconfig B\n\tbool\n\
config DRV\n\ttristate\nconfig EXTRA\n\ttristate\nconfig DEBUG_FS\n\tbool\n\
config 64BIT\n\tbool\nconfig WORD_SIZE\n\tint\n";
    let defaults = [
        ("Kconfig", kconfig),
        ("arch/x86/Makefile", ""),
        ("arch/arm64/Makefile", ""),
        ("arch/riscv/Makefile", ""),
        ("arch/powerpc/Makefile", ""),
    ];
    for (path, text) in defaults {
        if !all.iter().any(|(p, _)| p == path) {
            all.push((path.to_string(), text.to_string()));
        }
    }
    let paths: Vec<String> = all.iter().map(|(p, _)| p.clone()).collect();
    Tree::new(paths, move |path| {
        all.iter().find(|(p, _)| p == path).map(|(_, t)| t.clone())
    })
}

fn conds(index: &Index, path: &str) -> Vec<String> {
    index
        .rules(path)
        .iter()
        .map(|rule| match rule.arch {
            Some(arch) => format!("{arch}: {}", rule.cond),
            None => rule.cond.to_string(),
        })
        .collect()
}

#[test]
fn a_file_inherits_the_conditions_of_its_directories() {
    let tree = tree(&[
        ("Kbuild", "obj-y += kernel/\nobj-$(CONFIG_NET) += net/\n"),
        (
            "kernel/Makefile",
            "obj-y = fork.o\nobj-$(CONFIG_SMP) += smp.o\n",
        ),
        (
            "net/Makefile",
            "obj-y := core/\nobj-$(CONFIG_DRV) += drv.o\n",
        ),
        ("net/core/Makefile", "obj-y += sock.o missing.o\n"),
        ("kernel/fork.c", ""),
        ("kernel/smp.c", ""),
        ("net/drv.c", ""),
        ("net/core/sock.c", ""),
        ("net/core/unlisted.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "kernel/fork.c"), ["1"]);
    assert_eq!(conds(&index, "kernel/smp.c"), ["CONFIG_SMP"]);
    assert_eq!(conds(&index, "net/drv.c"), ["CONFIG_DRV && CONFIG_NET"]);
    assert_eq!(conds(&index, "net/core/sock.c"), ["CONFIG_NET"]);
    assert!(index.rules("net/core/unlisted.c").is_empty());
    let rule = &index.rules("net/drv.c")[0];
    assert_eq!((rule.makefile.as_str(), rule.line), ("net/Makefile", 2));
}

#[test]
fn an_object_is_linked_from_its_parts() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "obj-$(CONFIG_DRV) += drv.o\n\
             drv-objs := main.o\n\
             drv-y += core.o\n\
             drv-$(CONFIG_DEBUG_FS) += debugfs.o\n\
             drv-$(CONFIG_EXTRA) += extra.o\n\
             obj-$(CONFIG_A) += single.o\n",
        ),
        ("d/drv.c", ""),
        ("d/main.c", ""),
        ("d/core.S", ""),
        ("d/debugfs.c", ""),
        ("d/extra.c", ""),
        ("d/single.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "d/main.c"), ["CONFIG_DRV"]);
    assert_eq!(conds(&index, "d/core.S"), ["CONFIG_DRV"]);
    assert_eq!(
        conds(&index, "d/debugfs.c"),
        ["CONFIG_DEBUG_FS && CONFIG_DRV"]
    );
    // `drv-m` only counts when drv.o itself is a module.
    assert_eq!(
        conds(&index, "d/extra.c"),
        ["CONFIG_DRV=m && CONFIG_EXTRA=m || CONFIG_DRV && CONFIG_EXTRA=y"]
    );
    // drv.o is linked from parts, so drv.c is not compiled.
    assert!(index.rules("d/drv.c").is_empty());
    assert_eq!(conds(&index, "d/single.c"), ["CONFIG_A"]);
}

#[test]
fn conditionals_guard_the_lines_inside_them() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "ifdef CONFIG_SMP\n\
             obj-y += smp.o\n\
             else\n\
             obj-y += up.o\n\
             endif\n\
             ifeq ($(CONFIG_A)$(CONFIG_B),yy)\n\
             \tobj-y += both.o\n\
             else ifneq ($(CONFIG_A),)\n\
             \tobj-y += only_a.o\n\
             endif\n\
             ifneq ($(CONFIG_DRV),y)\n\
             obj-y += not_builtin.o\n\
             endif\n\
             ifeq \"$(CONFIG_64BIT)\" \"y\"\n\
             obj-y += quoted.o\n\
             endif\n\
             all: prepare\n\
             \tobj-y += recipe.o\n",
        ),
        ("d/smp.c", ""),
        ("d/up.c", ""),
        ("d/both.c", ""),
        ("d/only_a.c", ""),
        ("d/not_builtin.c", ""),
        ("d/quoted.c", ""),
        ("d/recipe.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "d/smp.c"), ["CONFIG_SMP"]);
    assert_eq!(conds(&index, "d/up.c"), ["!CONFIG_SMP"]);
    assert_eq!(conds(&index, "d/both.c"), ["CONFIG_A && CONFIG_B"]);
    assert_eq!(conds(&index, "d/only_a.c"), ["CONFIG_A && !CONFIG_B"]);
    assert_eq!(conds(&index, "d/not_builtin.c"), ["CONFIG_DRV!=y"]);
    assert_eq!(conds(&index, "d/quoted.c"), ["CONFIG_64BIT"]);
    assert!(index.rules("d/recipe.c").is_empty());
}

#[test]
fn make_functions_keep_the_conditions_of_their_words() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "obj-$(subst m,y,$(CONFIG_DRV)) += always_builtin.o\n\
             names := one two\n\
             obj-$(CONFIG_A) += $(addsuffix .o,$(names)) $(patsubst %,p_%.o,three)\n\
             obj-y += $(if $(CONFIG_B),with_b.o,without_b.o)\n\
             list-$(CONFIG_SMP) += smp.o\n\
             list-y := base.o $(list-y)\n\
             obj-y += $(list-y) $(filter-out one.o,$(names:=.o))\n\
             later = $(defined-below)\n\
             defined-below := lazy.o\n\
             obj-y += $(later)\n\
             ifneq ($(CONFIG_NET),)\n\
             prefix = pre_\n\
             obj-y += $(addprefix $(prefix),fixed.o)\n\
             endif\n",
        ),
        ("d/always_builtin.c", ""),
        ("d/one.c", ""),
        ("d/two.c", ""),
        ("d/p_three.c", ""),
        ("d/with_b.c", ""),
        ("d/without_b.c", ""),
        ("d/base.c", ""),
        ("d/smp.c", ""),
        ("d/lazy.c", ""),
        ("d/pre_fixed.c", ""),
        ("d/fixed.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "d/always_builtin.c"), ["CONFIG_DRV"]);
    assert_eq!(conds(&index, "d/one.c"), ["CONFIG_A"]);
    // Listed twice; the unconditional line wins.
    assert_eq!(conds(&index, "d/two.c"), ["1"]);
    assert_eq!(conds(&index, "d/p_three.c"), ["CONFIG_A"]);
    assert_eq!(conds(&index, "d/with_b.c"), ["CONFIG_B"]);
    assert_eq!(conds(&index, "d/without_b.c"), ["!CONFIG_B"]);
    assert_eq!(conds(&index, "d/base.c"), ["1"]);
    assert_eq!(conds(&index, "d/smp.c"), ["CONFIG_SMP"]);
    assert_eq!(conds(&index, "d/lazy.c"), ["1"]);
    // `prefix` is only set inside the conditional that uses it.
    assert_eq!(conds(&index, "d/pre_fixed.c"), ["CONFIG_NET"]);
    assert!(index.rules("d/fixed.c").is_empty());
}

#[test]
fn architecture_makefiles_add_directories_and_variables() {
    let tree = tree(&[
        ("Kbuild", "obj-y += arch/$(SRCARCH)/ $(ARCH_CORE) lib/\n"),
        (
            "arch/x86/Makefile",
            "ifeq ($(CONFIG_X86_32),y)\n\
             \tBITS := 32\n\
             else\n\
             \tBITS := 64\n\
             endif\n\
             export BITS\n\
             core-y += arch/x86/extra/\n\
             boot := arch/x86/boot\n\
             bzImage: vmlinux\n\
             \t$(Q)$(MAKE) $(build)=$(boot) $(KBUILD_IMAGE)\n",
        ),
        ("arch/x86/Kbuild", "obj-y += kernel/\n"),
        ("arch/x86/kernel/Makefile", "obj-y += head_$(BITS).o\n"),
        ("arch/x86/kernel/head_32.S", ""),
        ("arch/x86/kernel/head_64.S", ""),
        ("arch/x86/extra/Makefile", "obj-y += extra.o\n"),
        ("arch/x86/extra/extra.c", ""),
        (
            "arch/x86/boot/Makefile",
            "setup-y += main.o\ntargets += $(setup-y)\n",
        ),
        ("arch/x86/boot/main.c", ""),
        ("arch/arm64/Kbuild", "obj-y += kernel/\n"),
        ("arch/arm64/kernel/Makefile", "obj-y += head.o\n"),
        ("arch/arm64/kernel/head.S", ""),
        (
            "lib/Makefile",
            "obj-y += string.o\nobj-$(CONFIG_64BIT) += wide_$(SRCARCH).o\n",
        ),
        ("lib/string.c", ""),
        ("lib/wide_x86.c", ""),
        ("lib/wide_arm64.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(
        conds(&index, "arch/x86/kernel/head_64.S"),
        ["x86_64: CONFIG_X86_32!=y"]
    );
    assert_eq!(
        conds(&index, "arch/x86/kernel/head_32.S"),
        ["x86_64: CONFIG_X86_32=y"]
    );
    assert_eq!(conds(&index, "arch/x86/extra/extra.c"), ["x86_64: 1"]);
    assert_eq!(conds(&index, "arch/x86/boot/main.c"), ["x86_64: 1"]);
    assert_eq!(conds(&index, "arch/arm64/kernel/head.S"), ["arm64: 1"]);
    // The same rule on every architecture is reported once.
    assert_eq!(conds(&index, "lib/string.c"), ["1"]);
    assert_eq!(conds(&index, "lib/wide_x86.c"), ["x86_64: CONFIG_64BIT"]);
    assert_eq!(conds(&index, "lib/wide_arm64.c"), ["arm64: CONFIG_64BIT"]);
    // Scanning one architecture names it on every rule.
    let only = scan(&tree, &[Arch::Arm64]);
    assert_eq!(conds(&only, "lib/string.c"), ["arm64: 1"]);
    assert!(only.rules("arch/x86/extra/extra.c").is_empty());
}

#[test]
fn a_valued_symbol_in_a_name_is_bound_by_the_files_that_exist() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "obj-y += entry_$(CONFIG_WORD_SIZE).o\n\
             ifeq ($(CONFIG_WORD_SIZE),64)\n\
             obj-y += wide.o\n\
             endif\n",
        ),
        ("d/entry_32.S", ""),
        ("d/entry_64.S", ""),
        ("d/wide.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "d/entry_64.S"), ["CONFIG_WORD_SIZE=\"64\""]);
    assert_eq!(conds(&index, "d/wide.c"), ["CONFIG_WORD_SIZE=\"64\""]);
    let config = Config::parse("CONFIG_WORD_SIZE=64\n");
    assert_eq!(
        index.built("d/entry_64.S", Arch::X86_64, &config),
        Some(true)
    );
    assert_eq!(
        index.built("d/entry_32.S", Arch::X86_64, &config),
        Some(false)
    );
}

#[test]
fn tests_of_the_toolchain_are_reported_as_unknown() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "ifeq ($(call cc-option-yn,-mavx512f),y)\n\
             obj-$(CONFIG_A) += avx.o\n\
             endif\n\
             obj-y += plain.o\n\
             ccflags-y += $(call cc-option,-Wno-foo)\n",
        ),
        ("d/avx.c", ""),
        ("d/plain.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    let cond = &index.rules("d/avx.c")[0].cond;
    assert!(cond.to_string().starts_with("CONFIG_A && ?("), "{cond}");
    assert_eq!(cond.eval(&Config::parse("CONFIG_A=y\n")), None);
    assert_eq!(cond.eval(&Config::parse("")), Some(false));
    assert_eq!(conds(&index, "d/plain.c"), ["1"]);
}

#[test]
fn check_compares_the_index_with_a_build() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "obj-y += always.o\nobj-$(CONFIG_A) += a.o\nobj-$(CONFIG_B) += b.o\nobj-$(CONFIG_SMP) += smp.o\n",
        ),
        ("d/always.c", ""),
        ("d/a.c", ""),
        ("d/b.c", ""),
        ("d/smp.c", ""),
        ("d/hidden.c", ""),
        ("scripts/host.c", ""),
    ]);
    let index = scan(&tree, &[Arch::X86_64]);
    let config = Config::parse("CONFIG_A=y\nCONFIG_SMP=y\n# CONFIG_B is not set\n");
    // The build compiled hidden.c, which no Makefile line explains, and
    // did not compile smp.c although its condition holds.
    let sources = "./d/always.c\nd/sub/../a.c\nd/hidden.c\nd/generated.c\nscripts/host.c\n";
    let built = built_sources(&tree, sources.lines());
    assert_eq!(built.len(), 3);
    let report = check(&index, Arch::X86_64, &config, &built, &[]);
    assert_eq!((report.built, report.predicted, report.agreed), (3, 3, 2));
    assert_eq!(report.missed, ["d/hidden.c"]);
    assert_eq!(report.extra, ["d/smp.c"]);
    let known = Known::parse(
        "# kind\tarch\tpath\treason\nmissed\t*\td/hid*\tgenerated rule\nextra\tx86_64\td/smp.c\tnot linked\n",
    );
    let report = check(&index, Arch::X86_64, &config, &built, &known);
    assert!(report.missed.is_empty() && report.extra.is_empty());
    assert_eq!(report.known, 2);
}

#[test]
fn pattern_rules_name_sources_with_other_names() {
    let tree = tree(&[
        ("Kbuild", "obj-y += vdso/ hyp/\n"),
        (
            "vdso/Makefile",
            "obj-vdso64 = note-64.o getcpu-64.o\n\
             targets := $(obj-vdso64) vgettimeofday-64.o\n\
             obj-vdso64 := $(addprefix $(obj)/, $(obj-vdso64))\n\
             $(obj-vdso64): %-64.o: %.S FORCE\n\
             \t$(call if_changed_dep,vdso64as)\n\
             $(obj)/vgettimeofday-64.o: %-64.o: %.c FORCE\n\
             \t$(call if_changed_dep,cc_o_c)\n",
        ),
        ("vdso/note.S", ""),
        ("vdso/getcpu.S", ""),
        ("vdso/vgettimeofday.c", ""),
        (
            "hyp/Makefile",
            "hyp-obj-y := switch.o ../shared.o\n\
             hyp-obj-$(CONFIG_SMP) += smp.o\n\
             hyp-obj := $(patsubst %.o,%.nvhe.o,$(hyp-obj-y))\n\
             targets += $(hyp-obj)\n\
             $(obj)/%.nvhe.o: $(src)/%.c FORCE\n\
             \t$(call if_changed_rule,cc_o_c)\n",
        ),
        ("hyp/switch.c", ""),
        ("hyp/smp.c", ""),
        ("shared.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "vdso/note.S"), ["1"]);
    assert_eq!(conds(&index, "vdso/getcpu.S"), ["1"]);
    assert_eq!(conds(&index, "vdso/vgettimeofday.c"), ["1"]);
    assert_eq!(conds(&index, "hyp/switch.c"), ["1"]);
    assert_eq!(conds(&index, "hyp/smp.c"), ["CONFIG_SMP"]);
    assert_eq!(conds(&index, "shared.c"), ["1"]);
}

/// Linux v7.4-rc4 walks a directory with a recursive function. An earlier
/// version of the evaluator read `$1*` as `*` and walked the whole tree.
#[test]
fn recursive_functions_and_one_letter_variables() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "HERE := $(patsubst %/,%,$(dir $(abspath $(lastword $(MAKEFILE_LIST)))))\n\
             rwildcard = $(foreach d,$(wildcard $1*),$(call rwildcard,$d/,$(2)) $(filter $(subst *,%,$(2)),$d))\n\
             sources := $(call rwildcard,$(HERE)/,*.c)\n\
             obj-$(CONFIG_A) += $(patsubst $(HERE)/%.c,%.o,$(sources))\n",
        ),
        ("d/top.c", ""),
        ("d/sub/deep/leaf.c", ""),
        ("d/sub/header.h", ""),
        ("elsewhere/other.c", ""),
    ]);
    let index = scan(&tree, &Arch::ALL);
    assert_eq!(conds(&index, "d/top.c"), ["CONFIG_A"]);
    assert_eq!(conds(&index, "d/sub/deep/leaf.c"), ["CONFIG_A"]);
    assert!(index.rules("elsewhere/other.c").is_empty());
    assert!(index.incomplete().is_empty());
}

/// A Makefile the evaluator cannot finish is reported, not waited for.
#[test]
fn runaway_makefiles_stop_and_are_reported() {
    let tree = tree(&[
        ("Kbuild", "obj-y += loop/ fine/\n"),
        (
            "loop/Makefile",
            "grow = $(call grow,$1) $(call grow,$1) $(call grow,$1)\n\
             obj-y += $(call grow,x) early.o\n",
        ),
        ("loop/early.c", ""),
        ("fine/Makefile", "obj-y += ok.o\n"),
        ("fine/ok.c", ""),
    ]);
    let started = std::time::Instant::now();
    let index = scan(&tree, &[Arch::X86_64]);
    assert!(started.elapsed().as_secs() < 30);
    assert_eq!(index.incomplete(), ["loop"]);
    assert_eq!(conds(&index, "fine/ok.c"), ["x86_64: 1"]);
}

/// An object name with a wildcard next to a valued symbol does not say
/// which part of a file name is the value.
#[test]
fn a_wildcard_beside_a_valued_symbol_binds_nothing() {
    let tree = tree(&[
        ("Kbuild", "obj-y += d/\n"),
        (
            "d/Makefile",
            "obj-y += a*_$(CONFIG_WORD_SIZE).o ?$(CONFIG_WORD_SIZE).o\n",
        ),
        ("d/a_.c", ""),
        ("d/\u{e9}1.c", ""),
    ]);
    let index = scan(&tree, &[Arch::X86_64]);
    assert!(index.rules("d/a_.c").is_empty());
    assert!(index.rules("d/\u{e9}1.c").is_empty());
}

/// Modifiers before an assignment are read in a loop, however many, and
/// the name after the last one is what `export` exports.
#[test]
fn modifiers_before_an_assignment_may_repeat() {
    let makefile = format!("{}obj-y += a.o\n", "export ".repeat(100_000));
    let tree = tree(&[
        ("arch/x86/Makefile", "export override BITS := 64\n"),
        ("Kbuild", "obj-y += d/\n"),
        ("d/Makefile", &format!("{makefile}obj-y += b_$(BITS).o\n")),
        ("d/a.c", ""),
        ("d/b_64.c", ""),
    ]);
    let index = scan(&tree, &[Arch::X86_64]);
    assert_eq!(conds(&index, "d/a.c"), ["x86_64: 1"]);
    assert_eq!(conds(&index, "d/b_64.c"), ["x86_64: 1"]);
}

/// Makefiles that include each other over and over stop like any other
/// runaway Makefile.
#[test]
fn runaway_includes_stop_and_are_reported() {
    let tree = tree(&[
        ("Kbuild", "obj-y += loop/ fine/\n"),
        ("loop/Makefile", &"include loop/Makefile\n".repeat(30)),
        ("fine/Makefile", "obj-y += ok.o\n"),
        ("fine/ok.c", ""),
    ]);
    let started = std::time::Instant::now();
    let index = scan(&tree, &[Arch::X86_64]);
    assert!(started.elapsed().as_secs() < 30);
    assert_eq!(index.incomplete(), ["loop"]);
    assert_eq!(conds(&index, "fine/ok.c"), ["x86_64: 1"]);
}

/// Each construct here was read wrongly before a review pointed at it.
#[test]
fn make_is_followed_where_it_is_easy_to_go_wrong() {
    let mut all = vec![
        ("Kbuild", "obj-y += arch/$(SRCARCH)/ d/\n"),
        (
            "arch/x86/Makefile",
            "BITS := 64\nNAMES := one\nexport BITS NAMES\n\
             ifdef CONFIG_A\n\
             all:\n\
             \t$(Q)$(MAKE) $(build)=tools/a\n\
             endif\n\
             # $(Q)$(MAKE) $(build)=tools/never\n",
        ),
        ("arch/x86/Kbuild", ""),
        (
            "d/Makefile",
            "BITS ?= 32\n\
             NAMES += two\n\
             obj-y += bits_$(BITS).o $(addsuffix .o,$(NAMES))\n\
             pair = $(1)_$(2).o\n\
             outer = $(call pair,x,$(1))\n\
             obj-y += $(call outer,y)\n\
             obj-y += $(patsubst %.gone,,a.gone) $(wordlist 2,3,w1.o w2.o w3.o w4.o)\n\
             ifdef CONFIG_A\n\
             kind := a\n\
             else\n\
             kind := b\n\
             endif\n\
             ifdef CONFIG_A\n\
             else ifeq ($(kind),b)\n\
             obj-y += not_a.o\n\
             endif\n\
             include $(if $(CONFIG_B),d/more.mk)\n\
             obj-$(if $(patsubst %,,x),y,n) += empty.o\n",
        ),
        ("d/more.mk", "obj-y += more.o\n"),
        ("tools/a/Makefile", "obj-y += tool.o\n"),
        ("tools/never/Makefile", "obj-y += never.o\n"),
        ("tools/a/tool.c", ""),
        ("tools/never/never.c", ""),
    ];
    let files = [
        "bits_64.c",
        "bits_32.c",
        "one.c",
        "two.c",
        "x_y.c",
        "x_x.c",
        "w1.c",
        "w2.c",
        "w3.c",
        "w4.c",
        "not_a.c",
        "more.c",
        "empty.c",
    ];
    let paths: Vec<String> = files.iter().map(|f| format!("d/{f}")).collect();
    all.extend(paths.iter().map(|p| (p.as_str(), "")));
    let tree = tree(&all);
    let index = scan(&tree, &[Arch::X86_64]);
    let of = |path: &str| conds(&index, path);
    // `?=` and `+=` keep what the architecture Makefile exported.
    assert_eq!(of("d/bits_64.c"), ["x86_64: 1"]);
    assert!(of("d/bits_32.c").is_empty());
    assert_eq!(of("d/one.c"), ["x86_64: 1"]);
    assert_eq!(of("d/two.c"), ["x86_64: 1"]);
    // `$(1)` in an argument is the argument of the caller.
    assert_eq!(of("d/x_y.c"), ["x86_64: 1"]);
    assert!(of("d/x_x.c").is_empty());
    assert_eq!(of("d/w2.c"), ["x86_64: 1"]);
    assert_eq!(of("d/w3.c"), ["x86_64: 1"]);
    assert!(of("d/w1.c").is_empty() && of("d/w4.c").is_empty());
    // The test of `else ifeq` is read where the first branch does not hold.
    assert_eq!(of("d/not_a.c"), ["x86_64: !CONFIG_A"]);
    assert_eq!(of("d/more.c"), ["x86_64: CONFIG_B"]);
    // A word that a substitution empties is no word.
    assert!(of("d/empty.c").is_empty());
    assert_eq!(of("tools/a/tool.c"), ["x86_64: CONFIG_A"]);
    assert!(of("tools/never/never.c").is_empty());
}
