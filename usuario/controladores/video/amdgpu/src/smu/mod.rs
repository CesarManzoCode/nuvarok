//! El procesador de energía (SMU). `v12` es el de Renoir y Cezanne; `energia`,
//! la entrada para las demás gráficas: las integradas por su tabla de medidas y
//! las tarjetas por `tarjeta`, con los datos de cada generación en `familias`.
//! `encendido` pone en marcha las funciones de las Navi y `vega` las de Vega,
//! cuya tabla de potencia en Vega 10 arma `vega10`.
//! `video` enciende y apaga el motor de video.

pub mod encendido;
pub mod energia;
pub mod familias;
pub mod tarjeta;
pub mod v12;
pub mod guardia;
mod vega;
mod vega10;
pub mod video;
