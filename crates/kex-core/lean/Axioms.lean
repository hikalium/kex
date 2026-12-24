-- Prints the axioms each theorem in KexCore/Spec.lean depends on. `kex-verify` runs this file with
-- `lake env lean Axioms.lean` and fails when a theorem uses anything beyond Lean's three standard axioms.
import KexCore.Spec

#print axioms kex_core.line_range_ok_spec
#print axioms kex_core.window_first_spec
#print axioms kex_core.window_last_spec
#print axioms kex_core.context_window_spec
#print axioms kex_core.entry_end_sound
#print axioms kex_core.entry_end_complete
#print axioms kex_core.location_end_sound
#print axioms kex_core.first_piece_spec
#print axioms kex_core.first_piece_none
#print axioms kex_core.sealed_end_spec
#print axioms kex_core.chunk_of_byte
#print axioms kex_core.chunk_between
#print axioms kex_core.range_touches_keeps
#print axioms kex_core.range_touches_only
