// Dump decompiled C for the functions named in the script arguments.
//
// Used by tools/rea_decompile.sh against a cached project of a closed
// nv-kernel.o_binary, e.g.
//   analyzeHeadless <projdir> <proj> -process nv-kernel.o_binary -noanalysis \
//       -scriptPath tools/rea -postScript DecompileByName.java _nv041392rm
//
// @category REA

import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.listing.FunctionIterator;

public class DecompileByName extends GhidraScript {

    @Override
    public void run() throws Exception {
        String[] wanted = getScriptArgs();
        if (wanted.length == 0) {
            println("no function names given");
            return;
        }
        DecompInterface dec = new DecompInterface();
        if (!dec.openProgram(currentProgram)) {
            println("decompiler open failed: " + dec.getLastMessage());
            return;
        }
        for (String name : wanted) {
            boolean found = false;
            FunctionIterator it = currentProgram.getFunctionManager().getFunctions(true);
            while (it.hasNext()) {
                Function f = it.next();
                if (!f.getName().equals(name)) {
                    continue;
                }
                found = true;
                DecompileResults res = dec.decompileFunction(f, 120, monitor);
                println("==== " + f.getName() + " @ " + f.getEntryPoint());
                if (res != null && res.decompileCompleted() && res.getDecompiledFunction() != null) {
                    println(res.getDecompiledFunction().getC());
                } else {
                    println("FAILED: " + (res == null ? "null result" : res.getErrorMessage()));
                }
            }
            if (!found) {
                println("==== " + name + ": not found");
            }
        }
        dec.dispose();
    }
}
