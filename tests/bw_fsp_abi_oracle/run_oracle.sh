#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
STOCK580="${STOCK580_DIR:-${NVIDIA_OPEN_GPU_DIR:-}}"
if [[ -z "${STOCK580}" || ! -d "${STOCK580}/src/common/sdk/nvidia/inc" ]]; then
  echo "Set STOCK580_DIR (or NVIDIA_OPEN_GPU_DIR) to an NVIDIA open-gpu-kernel-modules 580.178.04 tree" >&2
  exit 2
fi
BINDATA_DIR="${REPO_ROOT}/src/nvidia/src/gpu/fsp_cot_gb202"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/bw_fsp_abi_oracle.XXXXXX")"
trap 'rm -rf "${TMP_DIR}"' EXIT

cc -std=c11 -Wall -Wextra -Werror -c \
  -isystem "${STOCK580}/src/common/sdk/nvidia/inc" \
  -isystem "${STOCK580}/src/common/inc" \
  -isystem "${STOCK580}/src/common/inc/swref" \
  -isystem "${STOCK580}/src/common/uproc/os/common/include" \
  -isystem "${STOCK580}/src/nvidia/arch/nvalloc/common/inc" \
  -isystem "${STOCK580}/src/nvidia/generated" \
  -isystem "${STOCK580}/src/nvidia/inc/kernel" \
  -isystem "${STOCK580}/src/nvidia/inc" \
  "${SCRIPT_DIR}/oracle.c" \
  -o "${TMP_DIR}/oracle.o"

cc -std=c11 -Wall -Wextra -Werror -c \
  -include "${STOCK580}/src/common/sdk/nvidia/inc/cpuopsys.h" \
  -isystem "${STOCK580}/src/common/sdk/nvidia/inc" \
  -isystem "${STOCK580}/src/common/sdk/nvidia/inc/hw" \
  -isystem "${STOCK580}/src/common/inc" \
  -isystem "${STOCK580}/src/common/inc/swref" \
  -isystem "${STOCK580}/src/common/inc/swref/published" \
  -isystem "${STOCK580}/src/common/shared/inc" \
  -isystem "${STOCK580}/src/common/shared/msgq/inc" \
  -isystem "${STOCK580}/src/common/uproc/os/common/include" \
  -isystem "${STOCK580}/src/common/nvlink/interface" \
  -isystem "${STOCK580}/src/common/nvlink/inband/interface" \
  -isystem "${STOCK580}/src/common/nvswitch/interface" \
  -isystem "${STOCK580}/src/common/nvswitch/common/inc" \
  -isystem "${STOCK580}/src/common/inc/displayport" \
  -isystem "${STOCK580}/src/nvidia/arch/nvalloc/common/inc" \
  -isystem "${STOCK580}/src/nvidia/arch/nvalloc/common/inc/gsp" \
  -isystem "${STOCK580}/src/nvidia/arch/nvalloc/unix/include" \
  -isystem "${STOCK580}/src/nvidia/generated" \
  -isystem "${STOCK580}/src/nvidia/inc/kernel" \
  -isystem "${STOCK580}/src/nvidia/inc/libraries" \
  -isystem "${STOCK580}/src/nvidia/inc" \
  -isystem "${STOCK580}/src/nvidia/interface" \
  -DNVRM -D_LANGUAGE_C -D__NO_CTYPE -DLOCK_VAL_ENABLED=0 \
  -DPORT_ATOMIC_64_BIT_SUPPORTED=1 -DPORT_IS_KERNEL_BUILD=1 -DPORT_IS_CHECKED_BUILD=0 \
  -DPORT_MODULE_atomic=1 -DPORT_MODULE_core=1 -DPORT_MODULE_cpu=1 -DPORT_MODULE_crypto=1 \
  -DPORT_MODULE_debug=1 -DPORT_MODULE_memory=1 -DPORT_MODULE_safe=1 -DPORT_MODULE_string=1 \
  -DPORT_MODULE_sync=1 -DPORT_MODULE_thread=1 -DPORT_MODULE_util=1 \
  -DPORT_MODULE_example=0 -DPORT_MODULE_mmio=0 -DPORT_MODULE_time=0 \
  -DRS_STANDALONE=0 -DRS_STANDALONE_TEST=0 -DRS_COMPATABILITY_MODE=1 -DRS_PROVIDES_API_STATE=0 \
  -DNV_CONTAINERS_NO_TEMPLATES \
  "${SCRIPT_DIR}/sysinfo_probe.c" \
  -o "${TMP_DIR}/sysinfo_probe.o"

cc "${TMP_DIR}/oracle.o" "${TMP_DIR}/sysinfo_probe.o" -o "${TMP_DIR}/oracle"
"${TMP_DIR}/oracle" "${BINDATA_DIR}" "${SCRIPT_DIR}"
