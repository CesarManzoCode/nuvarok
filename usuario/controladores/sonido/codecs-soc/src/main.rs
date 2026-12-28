//! Los códecs y amplificadores que el ACPI describe en I²C o SPI y que un DSP
//! de audio alimenta por I²S o TDM. Los periféricos SoundWire no pasan por aquí:
//! los maneja la tarjeta con la misma biblioteca.

#![no_std]
#![no_main]

extern crate alloc;

use codecs_soc::Medios;
use codecs_soc::maquina::Maquina;
use controlador::familias::sonido::{Componente, Sonido};
use controlador::{AparatoModulo, Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-sonido-codecs",
    familia: Sonido,
    reglas: &[
        Regla::acpi("10508825"), Regla::acpi("DLGS7219"),
        Regla::acpi("ESSX8316"), Regla::acpi("ESSX8326"), Regla::acpi("ESSX8336"), Regla::acpi("MX98373"), Regla::acpi("MX98390"), Regla::acpi("TXNW2563"), Regla::acpi("TXNW2781"), Regla::acpi("TIAS2781"), Regla::acpi("10EC1011"), Regla::acpi("10EC1015"), Regla::acpi("10EC5682"), Regla::acpi("10EC5640"), Regla::acpi("INT33CA"), Regla::acpi("10EC5645"), Regla::acpi("10EC5650"), Regla::acpi("10134242"), Regla::acpi("AWDZ8399"), Regla::acpi("1AEC8960"), Regla::acpi("10138960"), Regla::acpi("CSC355C"),
        Regla::acpi("CSC356C"),
    ],
    firmware: &["dsm_param.bin", "tas2563RCA1.bin", "tas2781RCA1.bin", "tas2563_coef.bin", "tas2781_coef.bin", "tas2563_cal_0x*.bin", "tas2781_cal_0x*.bin", "aw88399_acf.bin", "cirrus/cs35l5*", "cirrus/cs35l6*", "cs35l5*", "cs35l6*"],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Componente, Fallo> {
    let Contexto { aparato, identidad, avisos, firmware, diario, recursos, .. } = contexto;
    let medios = Medios { avisos, firmware, diario, maquina: Maquina::de(&recursos) };
    let codec = match aparato {
        AparatoModulo::I2c(a) => codecs_soc::codec_i2c(a, &identidad, medios)?,
        AparatoModulo::Spi(a) => codecs_soc::codec_spi(a, &identidad, medios)?,
        _ => return Err(Fallo::no_soportado("un códec de sonido que no esté en I²C ni en SPI")),
    };
    Ok(Componente::Codec(codec))
}
