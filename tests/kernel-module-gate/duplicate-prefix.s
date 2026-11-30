# Case for test_gate_cases.py in this directory: two code sections whose names share their first
# 256 characters. The relocation targets the endbr64 entry of the first section. Whether the checker
# sees the truncated form or a full name depends on the readelf implementation - 2.47 on this box
# prints names taken from the section string table truncated to 256, so both print as the same string
# and the target must be refused as ambiguous; an implementation that prints names in full gives a
# unique identity and the target resolves to the endbr64 entry. Either way the checker must not guess:
# a last-wins mapping would judge this relocation against the second section's ret. The test asserts
# both outcomes of the same rule and records which printing it saw.
.section ".text._RINvXs9_NtNtNtCshlK23TFNqsU_4core4iter8adapters4fuseINtB6_4FuseINtNtNtBc_5slice4iter4IterINtNtBc_6option6OptionNtNtNtCsgpg0phS4SCA_10nv_rs_core5rmapi3gpu12P2pLinkEntryEEEINtB6_8FuseImplBZ_E8try_folduNCINvNtNtNtBc_3ops12control_flow11ControlFlowuENCINvNvNtNtNtBa_6traits8iterator8Iterator3any5checkRB1L_NCNvMs7_B1N_INtB1N_5BoundKj0_B60_XXXXX","ax"
.LA:
	endbr64
	ret
.section ".text._RINvXs9_NtNtNtCshlK23TFNqsU_4core4iter8adapters4fuseINtB6_4FuseINtNtNtBc_5slice4iter4IterINtNtBc_6option6OptionNtNtNtCsgpg0phS4SCA_10nv_rs_core5rmapi3gpu12P2pLinkEntryEEEINtB6_8FuseImplBZ_E8try_folduNCINvNtNtNtBc_3ops12control_flow11ControlFlowuENCINvNvNtNtNtBa_6traits8iterator8Iterator3any5checkRB1L_NCNvMs7_B1N_INtB1N_5BoundKj0_B60_XXXXYYYYY","ax"
.LB:
	ret
.section .rodata,"a"
.quad	.LA			# readelf prints both names as the same 256-character string
