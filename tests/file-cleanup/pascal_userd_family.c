// SPDX-License-Identifier: MIT
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

typedef uint8_t u8;
typedef uint32_t u32;
typedef uint64_t u64;
typedef int32_t s32;
#include "rmapi_node.h"

static int expect_family(u32 boot0, int expected)
{
    int actual = nv_rs_pascal_userd_family(boot0);
    if (actual == expected)
        return 0;
    fprintf(stderr, "PMC_BOOT_0 %08x: expected USERD family %d, got %d\n",
            boot0, expected, actual);
    return 1;
}

int main(void)
{
    int failures = 0;
    /* Exact raw PMC_BOOT_0 family values used by the dedicated Pascal BAR1 root. */
    failures += expect_family(0x130000a1, 1); /* GP100 */
    failures += expect_family(0x134000a1, 1); /* GP104 */
    failures += expect_family(0x136000a1, 1); /* GP106 / P106-100 */
    failures += expect_family(0x137000a1, 1); /* GP107 */

    /* Keep the established GP102 fallback and reject unrelated/unsupported chips. */
    failures += expect_family(0x132000a1, 0); /* GP102 */
    failures += expect_family(0x138000a1, 0); /* GP108 */
    failures += expect_family(0x140000a1, 0); /* GV100 */
    failures += expect_family(0x124000a1, 0); /* GM204 */
    failures += expect_family(0, 0);
    return failures ? 1 : 0;
}
