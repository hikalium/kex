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

/-- An accepted location has compressed data, respects the size and line limits, and the returned end is the exact
    sum of its offset and length. -/
theorem location_end_sound (offset packed size lines : Std.U64) : WP.spec (
    location_end offset packed size lines)
    (fun r => forall e, r = some e ->
      e.val = offset.val + packed.val /\ 1 <= packed.val /\
      size.val <= 33554432 /\ 1 <= lines.val /\ lines.val <= size.val + 1) := by
  unfold location_end entry_end
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-! Chunks of the pack -/

/-- For a range with at least one byte and a chunk size of at least one byte, the first piece exists, starts
    exactly at `offset`, lies inside one chunk, and takes between 1 and `len` bytes. A reader that advances by
    `take` therefore makes progress and never reads outside the range or across a chunk boundary. -/
theorem first_piece_spec (offset len chunk_size : Std.U64)
    (h_chunk : 1 <= chunk_size.val) (h_len : 1 <= len.val) : WP.spec (
    first_piece offset len chunk_size)
    (fun r => exists p, r = some p /\
      chunk_size.val * p.chunk.val + p.skip.val = offset.val /\
      p.skip.val + p.take.val <= chunk_size.val /\
      1 <= p.take.val /\ p.take.val <= len.val) := by
  have h_split := Nat.div_add_mod offset.val chunk_size.val
  have h_skip := Nat.mod_lt offset.val (show 0 < chunk_size.val by omega)
  unfold first_piece
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- Nothing is read from an empty range or with a chunk size of zero. -/
theorem first_piece_none (offset len chunk_size : Std.U64)
    (h : chunk_size.val = 0 \/ len.val = 0) : WP.spec (
    first_piece offset len chunk_size)
    (fun r => r = none) := by
  unfold first_piece
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- The offset where the next build appends is not before the end of this build and less than one chunk after it,
    and an end that already lies on a chunk boundary is kept. So no build writes into a chunk of an earlier one. -/
theorem sealed_end_spec (e chunk_size : Std.U64) : WP.spec (
    sealed_end e chunk_size)
    (fun r => forall s, r = some s ->
      e.val <= s.val /\ s.val < e.val + chunk_size.val /\ (e.val % chunk_size.val = 0 -> s.val = e.val)) := by
  have h_over : 0 < chunk_size.val -> e.val % chunk_size.val < chunk_size.val := Nat.mod_lt e.val
  unfold sealed_end
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-! Chunks that may be deleted -/

/-- The chunk that holds a byte is the byte's offset divided by the chunk size. `first_piece_spec` states where a
    piece lies in this form: `chunk_size * chunk + skip = offset` with `skip < chunk_size`. -/
theorem chunk_of_byte (chunk_size chunk skip byte : Nat)
    (h_at : chunk_size * chunk + skip = byte) (h_skip : skip < chunk_size) : byte / chunk_size = chunk := by
  subst h_at
  rw [Nat.mul_add_div (by omega), Nat.div_eq_of_lt h_skip]
  omega

/-- A chunk that holds a byte of a range lies between the chunks of the first and of the last byte of the range,
    and no chunk lies after the one of the largest offset. -/
theorem chunk_between (offset len chunk_size byte limit : Nat)
    (h_first : offset <= byte) (h_last : byte < offset + len) (h_limit : byte <= limit) :
    offset / chunk_size <= byte / chunk_size /\ byte / chunk_size <= (offset + (len - 1)) / chunk_size /\
      byte / chunk_size <= limit / chunk_size :=
  ⟨Nat.div_le_div_right h_first, Nat.div_le_div_right (by omega), Nat.div_le_div_right h_limit⟩

/-- A chunk that holds a byte of the range is touched. `kex_data::retain::plan` deletes a chunk file only when
    `range_touches` is false for every range that a kept index may read. So whatever part of such a range a reader
    asks for, the chunk of each piece that `first_piece` returns (the piece starts at a byte of the range, and
    `first_piece_spec` gives `chunk_size * chunk + skip = byte` with `skip < chunk_size`) is never deleted. -/
theorem range_touches_keeps (offset len chunk_size chunk skip byte : Std.U64)
    (h_first : offset.val <= byte.val) (h_last : byte.val < offset.val + len.val)
    (h_at : chunk_size.val * chunk.val + skip.val = byte.val) (h_skip : skip.val < chunk_size.val) : WP.spec (
    range_touches offset len chunk_size chunk)
    (fun r => r = true) := by
  have h_chunk := chunk_of_byte chunk_size.val chunk.val skip.val byte.val h_at h_skip
  have h_byte : byte.val <= 18446744073709551615 := by scalar_tac
  have h_between := chunk_between offset.val len.val chunk_size.val byte.val 18446744073709551615
    h_first h_last h_byte
  rw [h_chunk] at h_between
  unfold range_touches
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

/-- Nothing is touched by an empty range, and no chunk before the one of the first byte or after the one of the
    last byte is touched. So only chunks that hold a byte of a needed range are kept for it. -/
theorem range_touches_only (offset len chunk_size chunk : Std.U64)
    (h_end : offset.val + len.val <= 18446744073709551616) : WP.spec (
    range_touches offset len chunk_size chunk)
    (fun r => r = true -> 1 <= len.val /\ 1 <= chunk_size.val /\
      offset.val / chunk_size.val <= chunk.val /\
      chunk.val <= (offset.val + (len.val - 1)) / chunk_size.val) := by
  unfold range_touches
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (repeat' split)
  all_goals (try step*)
  all_goals (try simp_all [global_simps])
  all_goals (first | omega | scalar_tac)

end kex_core
