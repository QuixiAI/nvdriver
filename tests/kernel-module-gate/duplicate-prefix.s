# Case for test_gate_cases.py in this directory: two code sections whose names share their first
# 256 characters. readelf prints both as the same string, so the truncated name is not a unique
# identity: keeping whichever section was seen last would judge a relocation against the other
# section's instruction. The relocation targets the endbr64 entry of the first section, which a
# last-wins mapping would resolve to the second section's ret. The checker must refuse the
# ambiguous target instead of guessing.
.section ".text._RINvXs9_NtNtNtCshlK23TFNqsU_4core4iter8adapters4fuseINtB6_4FuseINtNtNtBc_5slice4iter4IterINtNtBc_6option6OptionNtNtNtCsgpg0phS4SCA_10nv_rs_core5rmapi3gpu12P2pLinkEntryEEEINtB6_8FuseImplBZ_E8try_folduNCINvNtNtNtBc_3ops12control_flow11ControlFlowuENCINvNvNtNtNtBa_6traits8iterator8Iterator3any5checkRB1L_NCNvMs7_B1N_INtB1N_5BoundKj0_B60_XXXXX","ax"
.LA:
	endbr64
	ret
.section ".text._RINvXs9_NtNtNtCshlK23TFNqsU_4core4iter8adapters4fuseINtB6_4FuseINtNtNtBc_5slice4iter4IterINtNtBc_6option6OptionNtNtNtCsgpg0phS4SCA_10nv_rs_core5rmapi3gpu12P2pLinkEntryEEEINtB6_8FuseImplBZ_E8try_folduNCINvNtNtNtBc_3ops12control_flow11ControlFlowuENCINvNvNtNtNtBa_6traits8iterator8Iterator3any5checkRB1L_NCNvMs7_B1N_INtB1N_5BoundKj0_B60_XXXXYYYYY","ax"
.LB:
	ret
.section .rodata,"a"
.quad	.LA			# readelf prints both names as the same 256-character string
