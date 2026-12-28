//! Tablas iniciales de registros. Generado por `extraer-tablas.py`: no editar.
//!
//! Los valores vienen de las tablas que Atheros publicó:
//! Copyright (c) 2008-2014 Atheros Communications Inc. / Qualcomm Atheros Inc.
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES.

#![allow(dead_code)]

use super::Tabla;

const DATOS: &[u8] = include_bytes!("ar9002.bin");

pub const AR5416MODES: Tabla = Tabla::nueva(DATOS, 0, 63, 5);
pub const AR5416COMMON: Tabla = Tabla::nueva(DATOS, 677, 374, 2);
pub const AR5416BB_RFGAIN: Tabla = Tabla::nueva(DATOS, 2921, 64, 3);
pub const AR5416BANK6TPC: Tabla = Tabla::nueva(DATOS, 3501, 33, 3);
pub const AR5416ADDAC: Tabla = Tabla::nueva(DATOS, 3736, 37, 2);
pub const AR5416BANK6TPC_9100: Tabla = Tabla::nueva(DATOS, 3958, 33, 3);
pub const AR5416MODES_9160: Tabla = Tabla::nueva(DATOS, 4193, 64, 5);
pub const AR5416COMMON_9160: Tabla = Tabla::nueva(DATOS, 4877, 374, 2);
pub const AR5416ADDAC_9160: Tabla = Tabla::nueva(DATOS, 7121, 32, 2);
pub const AR5416ADDAC_9160_1_1: Tabla = Tabla::nueva(DATOS, 7313, 32, 2);
pub const AR9280MODES_9280_2: Tabla = Tabla::nueva(DATOS, 7505, 46, 5);
pub const AR9280COMMON_9280_2: Tabla = Tabla::nueva(DATOS, 8027, 340, 2);
pub const AR9280MODES_FAST_CLOCK_9280_2: Tabla = Tabla::nueva(DATOS, 10067, 13, 3);
pub const AR9280MODES_BACKOFF_23DB_RXGAIN_9280_2: Tabla = Tabla::nueva(DATOS, 10190, 130, 5);
pub const AR9280MODES_ORIGINAL_RXGAIN_9280_2: Tabla = Tabla::nueva(DATOS, 11620, 130, 5);
pub const AR9280MODES_BACKOFF_13DB_RXGAIN_9280_2: Tabla = Tabla::nueva(DATOS, 13050, 130, 5);
pub const AR9280MODES_HIGH_POWER_TX_GAIN_9280_2: Tabla = Tabla::nueva(DATOS, 14480, 31, 5);
pub const AR9280MODES_ORIGINAL_TX_GAIN_9280_2: Tabla = Tabla::nueva(DATOS, 14785, 31, 5);
pub const AR9280PCIEPHY_CLKREQ_ALWAYS_ON_L1_9280: Tabla = Tabla::nueva(DATOS, 15082, 10, 2);
pub const AR9285MODES_9285_1_2: Tabla = Tabla::nueva(DATOS, 15142, 302, 5);
pub const AR9285COMMON_9285_1_2: Tabla = Tabla::nueva(DATOS, 18448, 316, 2);
pub const AR9285MODES_HIGH_POWER_TX_GAIN_9285_1_2: Tabla = Tabla::nueva(DATOS, 20344, 37, 5);
pub const AR9285MODES_ORIGINAL_TX_GAIN_9285_1_2: Tabla = Tabla::nueva(DATOS, 20659, 37, 5);
pub const AR9285MODES_XE2_0_NORMAL_POWER: Tabla = Tabla::nueva(DATOS, 20974, 37, 5);
pub const AR9285MODES_XE2_0_HIGH_POWER: Tabla = Tabla::nueva(DATOS, 21297, 37, 5);
pub const AR9287MODES_9287_1_1: Tabla = Tabla::nueva(DATOS, 21620, 43, 5);
pub const AR9287COMMON_9287_1_1: Tabla = Tabla::nueva(DATOS, 22125, 365, 2);
pub const AR9287COMMON_NORMAL_CCK_FIR_COEFF_9287_1_1: Tabla = Tabla::nueva(DATOS, 24315, 3, 2);
pub const AR9287COMMON_JAPAN_2484_CCK_FIR_COEFF_9287_1_1: Tabla = Tabla::nueva(DATOS, 24333, 3, 2);
pub const AR9287MODES_TX_GAIN_9287_1_1: Tabla = Tabla::nueva(DATOS, 24351, 45, 5);
pub const AR9287MODES_RX_GAIN_9287_1_1: Tabla = Tabla::nueva(DATOS, 24842, 258, 5);
pub const AR9271MODES_9271: Tabla = Tabla::nueva(DATOS, 27680, 303, 5);
pub const AR9271COMMON_9271: Tabla = Tabla::nueva(DATOS, 30989, 325, 2);
pub const AR9271MODES_9271_ANI_REG: Tabla = Tabla::nueva(DATOS, 32939, 8, 5);
pub const AR9271MODES_NORMAL_POWER_TX_GAIN_9271: Tabla = Tabla::nueva(DATOS, 33003, 33, 5);
pub const AR9271MODES_HIGH_POWER_TX_GAIN_9271: Tabla = Tabla::nueva(DATOS, 33290, 33, 5);
pub const AR5416BANK0: Tabla = Tabla::nueva(DATOS, 33589, 2, 2);
pub const AR5416BANK1: Tabla = Tabla::nueva(DATOS, 33601, 2, 2);
pub const AR5416BANK2: Tabla = Tabla::nueva(DATOS, 33613, 2, 2);
pub const AR5416BANK3: Tabla = Tabla::nueva(DATOS, 33625, 1, 3);
pub const AR5416BANK7: Tabla = Tabla::nueva(DATOS, 33636, 3, 2);
