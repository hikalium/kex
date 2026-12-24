-- Theorems about the functions Aeneas generated from crates/kex-core/src/lib.rs (KexCore/Funs.lean). The generated
-- files are never edited by hand; the properties are stated only here. Each theorem is a Hoare triple
-- `WP.spec (f x) (fun r => P r)`: the function returns a value without panicking or overflowing, and the value
-- satisfies P.
import KexCore.Funs

open Aeneas Aeneas.Std Result

namespace kex_core

-- Every proof follows the same steps. `step*` applies the specifications of the arithmetic and of the functions
-- proved earlier, `simp_all` removes the `ok` binds and constant matches, `split` separates the remaining `if`
-- branches, and `omega` or `scalar_tac` closes the arithmetic on natural numbers.

/-! Line ranges -/

/-- A range is accepted exactly when it starts at line 1 or later, is not reversed, and ends inside the file. -/
theorem line_range_ok_spec (first last lines : Std.U64) : WP.spec (
    line_range_ok first last lines)
    (fun r => (r = true <-> (1 <= first.val /\ first.val <= last.val /\ last.val <= lines.val))) := by
  unfold line_range_ok
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- The first printed line is at least 1, is not after the selection, and is at most `context` lines before it. -/
@[step]
theorem window_first_spec (first context : Std.U64) : WP.spec (
    window_first first context)
    (fun r => 1 <= r.val /\ (1 <= first.val -> r.val <= first.val) /\ first.val <= r.val + context.val) := by
  unfold window_first
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- The last printed line is inside the file, is not before a selection that ends inside the file, and is at most
    `context` lines after it. -/
@[step]
theorem window_last_spec (last context lines : Std.U64) : WP.spec (
    window_last last context lines)
    (fun r => r.val <= lines.val /\ (last.val <= lines.val -> last.val <= r.val) /\
      r.val <= last.val + context.val) := by
  unfold window_last
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- For any selection, the printed window stays between line 1 and the end of the file and reaches at most
    `context` lines beyond the selection. For a selection that lies inside the file it contains the selection. -/
theorem context_window_spec (first last context lines : Std.U64) : WP.spec (
    context_window first last context lines)
    (fun w => 1 <= w.first.val /\ w.last.val <= lines.val /\
      (1 <= first.val -> w.first.val <= first.val) /\
      (last.val <= lines.val -> last.val <= w.last.val) /\
      first.val <= w.first.val + context.val /\ w.last.val <= last.val + context.val) := by
  unfold context_window
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-! Index rows -/

/-- An accepted row starts where the previous one ended, has compressed data, respects the size and line limits,
    and the returned end is the exact sum of its offset and length (the addition did not overflow). -/
theorem entry_end_sound (expected offset packed size lines : Std.U64) : WP.spec (
    entry_end expected offset packed size lines)
    (fun r => forall e, r = some e ->
      offset.val = expected.val /\ e.val = offset.val + packed.val /\ 1 <= packed.val /\
      size.val <= 33554432 /\ 1 <= lines.val /\ lines.val <= size.val + 1) := by
  unfold entry_end
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- Every row that meets the conditions and whose end fits in a `u64` is accepted. -/
theorem entry_end_complete (expected offset packed size lines : Std.U64)
    (h_offset : offset.val = expected.val) (h_packed : 1 <= packed.val) (h_size : size.val <= 33554432)
    (h_lines : 1 <= lines.val /\ lines.val <= size.val + 1)
    (h_end : offset.val + packed.val <= 18446744073709551615) : WP.spec (
    entry_end expected offset packed size lines)
    (fun r => exists e, r = some e) := by
  unfold entry_end
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

end kex_core
