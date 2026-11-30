# Control case for tools/test_kernel_module_gate.sh: the same kind of data
# relocation, but landing on the function entry (addend 0) that starts with endbr64,
# which is the shape objtool accepts. The gate must pass it.
.section .text,"ax"
.Lentry:
	endbr64
	ret
.section .rodata,"a"
.quad	.Lentry			# readelf reports this as .text + 0
