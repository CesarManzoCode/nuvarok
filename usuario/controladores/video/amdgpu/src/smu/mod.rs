//! El procesador de energía (SMU). `v12` es el de Renoir y Cezanne; `energia`,
//! la entrada para las demás gráficas: las integradas por su tabla de medidas y
//! las tarjetas por `tarjeta`, con los datos de cada generación en `familias`.
//! `video` enciende y apaga el motor de video.

pub mod encendido;
pub mod energia;
pub mod familias;
pub mod tarjeta;
pub mod v12;
pub mod video;
