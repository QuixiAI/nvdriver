// SPDX-License-Identifier: MIT
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include "../../kernel-open/nvidia/cold_owner_lifecycle.h"

static unsigned int queue_init_calls;
static unsigned int queue_destroy_calls;
static unsigned int driver_register_calls;
static unsigned int driver_unregister_calls;
static int queue_init_result;
static int driver_register_result;

static int queue_init(void)
{
    queue_init_calls++;
    return queue_init_result;
}
static void queue_destroy(void) { queue_destroy_calls++; }
static int driver_register(void)
{
    driver_register_calls++;
    return driver_register_result;
}
static void driver_unregister(void) { driver_unregister_calls++; }

static const struct nv_rs_cold_owner_lifecycle_ops ops = {
    queue_init, queue_destroy, driver_register, driver_unregister,
};

static void reset(void)
{
    queue_init_calls = queue_destroy_calls = 0;
    driver_register_calls = driver_unregister_calls = 0;
    queue_init_result = driver_register_result = 0;
}

int main(void)
{
    reset();
    queue_init_result = -ENOMEM;
    assert(nv_rs_cold_owner_register(&ops) == -ENOMEM);
    assert(queue_init_calls == 1 && driver_register_calls == 0);
    assert(queue_destroy_calls == 0 && driver_unregister_calls == 0);

    reset();
    driver_register_result = -ENODEV;
    assert(nv_rs_cold_owner_register(&ops) == -ENODEV);
    assert(queue_init_calls == 1 && driver_register_calls == 1);
    assert(queue_destroy_calls == 1 && driver_unregister_calls == 0);

    reset();
    assert(nv_rs_cold_owner_register(&ops) == 0);
    assert(queue_init_calls == 1 && driver_register_calls == 1);
    assert(queue_destroy_calls == 0 && driver_unregister_calls == 0);
    nv_rs_cold_owner_unregister(&ops);
    assert(driver_unregister_calls == 1 && queue_destroy_calls == 1);

    puts("cold owner lifecycle: 12 checks passed");
    return 0;
}
