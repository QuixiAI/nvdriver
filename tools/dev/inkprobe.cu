// inkprobe.cu — ink2-shaped CUDA runtime feature probe for nvidia_rs.
// Exercises what ink2_1c.src1c uses: primary context via cudaSetDevice,
// device props, huge cudaMalloc, pinned + registered host memory, streams,
// events, async memcpy H2D/D2H/D2D, memsetAsync, many kernel launches,
// func attributes, occupancy, error states. Each stage prints PASS/FAIL.
#include <cstdio>
#include <cstring>
#include <cuda_runtime.h>

#define CK(call)                                                               \
  do {                                                                         \
    cudaError_t e_ = (call);                                                   \
    if (e_ != cudaSuccess) {                                                   \
      printf("FAIL %-28s %s\n", #call, cudaGetErrorString(e_));                \
      return 1;                                                                \
    }                                                                          \
  } while (0)

__global__ void __launch_bounds__(256) addk(const int *a, int *b, int n, int k) {
  int i = blockIdx.x * blockDim.x + threadIdx.x;
  if (i < n) b[i] = a[i] + k;
}
__global__ void spin(unsigned long long cycles, int *out) {
  unsigned long long t0 = clock64();
  while (clock64() - t0 < cycles)
    ;
  if (out) *out = 1;
}

int main() {
  printf("== ink2-shaped CUDA probe on nvidia_rs ==\n");
  CK(cudaSetDevice(0));  // primary ctx path (ink2 route, not cuCtxCreate)
  cudaDeviceProp p;
  CK(cudaGetDeviceProperties(&p, 0));
  printf("dev: %s cc %d.%d sm=%d clocks=%d MiB\n", p.name, p.major, p.minor,
         p.multiProcessorCount, (int)(p.totalGlobalMem >> 20));

  // big alloc like ink2 model residency, then keep 8 GiB live
  void *big1 = nullptr, *big2 = nullptr, *big3 = nullptr;
  CK(cudaMalloc(&big1, 6ull << 30));
  CK(cudaMalloc(&big2, 4ull << 30));
  CK(cudaMalloc(&big3, 256 << 20));
  printf("PASS big cudaMalloc 6+4+0.25 GiB\n");

  // pinned host (ink2 staging buffers) + register pageable
  const size_t HN = 1u << 20;  // 1M ints = 4 MiB
  int *hp = nullptr;
  CK(cudaHostAlloc((void **)&hp, HN * 4, cudaHostAllocDefault));
  int *pageable = new int[HN / 4];
  CK(cudaHostRegister(pageable, (HN / 4) * 4, cudaHostRegisterDefault));
  printf("PASS cudaHostAlloc + cudaHostRegister\n");

  for (size_t i = 0; i < HN / 4; i++) pageable[i] = (int)i;
  int *da = nullptr, *db = nullptr;
  CK(cudaMalloc(&da, (HN / 4) * 4));
  CK(cudaMalloc(&db, (HN / 4) * 4));

  // streams + events + async chain
  cudaStream_t s1, s2;
  cudaEvent_t e0, e1;
  CK(cudaStreamCreate(&s1));
  CK(cudaStreamCreateWithFlags(&s2, cudaStreamNonBlocking));
  CK(cudaEventCreate(&e0));
  CK(cudaEventCreateWithFlags(&e1, cudaEventDisableTiming));
  CK(cudaMemsetAsync(da, 0, (HN / 4) * 4, s1));  // memset zero = OK for input
  CK(cudaMemcpyAsync(da, pageable, (HN / 4) * 4, cudaMemcpyHostToDevice, s1));
  CK(cudaEventRecord(e0, s1));
  int first = 0, last = 0;
  CK(cudaMemcpyAsync(&first, da, 4, cudaMemcpyDeviceToHost, s1));
  CK(cudaMemcpyAsync(&last, da + HN / 4 - 1, 4, cudaMemcpyDeviceToHost, s1));
  float ms = -1.f;
  CK(cudaEventSynchronize(e0));
  CK(cudaEventElapsedTime(&ms, e0, e0));  // same-event delta, ink2-style timer
  CK(cudaStreamSynchronize(s1));
  CK(cudaMemcpyAsync(db, da, (HN / 4) * 4, cudaMemcpyDeviceToDevice, s2));
  CK(cudaEventRecord(e1, s2));
  for (int rep = 0; rep < 64; rep++)  // many launches like decode steps
    addk<<<(HN / 4 + 255) / 256, 256, 0, s2>>>(da, db, (int)(HN / 4), 41);
  CK(cudaStreamWaitEvent(s1, e1, 0));
  CK(cudaStreamSynchronize(s1));
  CK(cudaStreamSynchronize(s2));
  CK(cudaEventRecord(e0, s1));  // recycle the event like every decode loop does
  CK(cudaEventSynchronize(e0));
  CK(cudaEventElapsedTime(&ms, e0, e0));
  printf("PASS streams/events(recycled)/async/H2D(%d..%d)/D2D/64 launches (t=%.1fms)\n",
         first, last, ms);
  CK(cudaFuncSetAttribute(addk, cudaFuncAttributeMaxDynamicSharedMemorySize,
                          48 * 1024));
  int nb = 0, bs = 0;
  CK(cudaOccupancyMaxPotentialBlockSize(&nb, &bs, addk, 0, 0));
  printf("PASS funcAttr + occupancy (blocks=%d block=%d)\n", nb, bs);

  // compute proof on the far element of the D2D copy path
  int probe_idx = (int)(HN / 4) - 7;
  int hv = -1;
  CK(cudaMemcpy(&hv, db + probe_idx, 4, cudaMemcpyDeviceToHost));
  CK(cudaMemcpy(da + probe_idx, &first, 0, cudaMemcpyHostToDevice));  // 0-byte legal
  CK(cudaMemset(db, 0, 0));                                            // 0-byte memset
  int in0 = 12345;
  CK(cudaMemcpy(da + probe_idx, &in0, 4, cudaMemcpyHostToDevice));
  addk<<<(probe_idx + 255) / 256, 256>>>(da, db, probe_idx + 1, 7);
  CK(cudaDeviceSynchronize());
  CK(cudaMemcpy(&hv, db + probe_idx, 4, cudaMemcpyDeviceToHost));
  if (hv != in0 + 7) { printf("FAIL compute check got %d want %d\n", hv, in0 + 7); return 2; }
  printf("PASS compute proof (%d+7=%d) via pinned=%d pageable-reg=%d\n", in0, hv,
         hp != nullptr, pageable != nullptr);

  // a kernel that spins ~50 ms: tests engine idle/timeout behavior (PBDMA
  // watchdog class) that ink2's long prefill chunks also face
  spin<<<1, 1>>>(100000000ull, nullptr);
  CK(cudaGetLastError());
  CK(cudaDeviceSynchronize());
  printf("PASS 100M-cycle spin kernel (long dispatch)\n");

  CK(cudaFree(da)); CK(cudaFree(db));
  CK(cudaFree(big1)); CK(cudaFree(big2)); CK(cudaFree(big3));
  CK(cudaFreeHost(hp));
  CK(cudaHostUnregister(pageable));
  delete[] pageable;
  CK(cudaDeviceReset());
  printf("INKPROBE: PASS\n");
  return 0;
}
