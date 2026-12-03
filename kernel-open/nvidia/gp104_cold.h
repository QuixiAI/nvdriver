/* SPDX-License-Identifier: MIT */
#ifndef NV_RS_GP104_COLD_H
#define NV_RS_GP104_COLD_H
#include <linux/types.h>

bool nv_rs_gp104_cold_enabled(void);
int nv_rs_gp104_cold_register(void);
void nv_rs_gp104_cold_unregister(void);

#endif
