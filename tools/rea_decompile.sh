#!/bin/bash
# Decompile named functions from a cached Ghidra project of a closed nv-kernel.o_binary.
#
# Why this exists: Ghidra's analyzeHeadless defaults to a 2 GB heap
# (support/analyzeHeadless: MAXMEM_DEFAULT=2G, overridable only through GHIDRA_MAXMEM /
# GHIDRA_HEADLESS_MAXMEM). The closed nv-kernel.o_binary objects are ~100-113 MB, so the
# default dies with "java.lang.OutOfMemoryError: Java heap space" before decompiling anything.
#
# One-time project setup (per release), outside /tmp:
#   export GHIDRA_HEADLESS_MAXMEM=6G
#   export TMPDIR="$HOME/nvdriver-analysis/ghidra/tmp"
#   mkdir -p "$TMPDIR"
#   export GHIDRA_HEADLESS_JAVA_OPTIONS="-Djava.io.tmpdir=$TMPDIR"
#   analyzeHeadless "$REA_PROJECT_DIR" rm580 -import \
#       ~/nvdriver-analysis/580.178.04/extracted/kernel/nvidia/nv-kernel.o_binary -noanalysis
#   analyzeHeadless "$REA_PROJECT_DIR" rm620 -import \
#       ~/nvdriver-analysis/620.73.04/extracted/kernel/nvidia/nv-kernel.o_binary -noanalysis
#
# Usage: tools/rea_decompile.sh <symbol> [<symbol>...]
#   REA_PROJECT_NAME   cached project (default rm580; use rm620 for 620.73.04)
#   REA_PROJECT_DIR    directory holding the projects
#   REA_PROGRAM_NAME   program inside the project (default nv-kernel.o_binary)
#   REA_TMPDIR         JVM temp dir; must not be /tmp
#   GHIDRA_INSTALL_DIR Ghidra installation (default ~/ghidra_12.2_PUBLIC)
#
# The projects are imported with -noanalysis, so pseudocode has param_N / undefinedN types
# and no cross-references: offsets and immediates are usable, structure recovery is not.
set -euo pipefail

REPO_ROOT=$(cd "$(dirname "$0")/.." && pwd)

GHIDRA_INSTALL_DIR=${GHIDRA_INSTALL_DIR:-$HOME/ghidra_12.2_PUBLIC}
REA_PROJECT_DIR=${REA_PROJECT_DIR:-$HOME/nvdriver-analysis/ghidra/projects}
REA_PROJECT_NAME=${REA_PROJECT_NAME:-rm580}
REA_PROGRAM_NAME=${REA_PROGRAM_NAME:-nv-kernel.o_binary}
REA_TMPDIR=${REA_TMPDIR:-$HOME/nvdriver-analysis/ghidra/tmp}

if [ "$#" -eq 0 ]; then
    echo "usage: $0 <symbol> [<symbol>...]" >&2
    exit 2
fi

if [ ! -d "$REA_PROJECT_DIR/$REA_PROJECT_NAME.rep" ]; then
    echo "no cached project at $REA_PROJECT_DIR/$REA_PROJECT_NAME.rep" >&2
    echo "see the header of $0 for the analyzeHeadless import command" >&2
    exit 1
fi

export GHIDRA_HEADLESS_MAXMEM=${GHIDRA_HEADLESS_MAXMEM:-6G}
# TMPDIR alone does not move Ghidra's scratch files: it prefers application.tempdir, then
# java.io.tmpdir. Pass the latter explicitly so nothing lands in /tmp.
export GHIDRA_HEADLESS_JAVA_OPTIONS=${GHIDRA_HEADLESS_JAVA_OPTIONS:--XX:ActiveProcessorCount=4 -XX:-UsePerfData -Djava.io.tmpdir=$REA_TMPDIR}
export TMPDIR=$REA_TMPDIR
mkdir -p "$TMPDIR"

exec "$GHIDRA_INSTALL_DIR/support/analyzeHeadless" \
    "$REA_PROJECT_DIR" "$REA_PROJECT_NAME" \
    -process "$REA_PROGRAM_NAME" -noanalysis \
    -scriptPath "$REPO_ROOT/tools/rea" \
    -postScript DecompileByName.java "$@" \
    -max-cpu 4
