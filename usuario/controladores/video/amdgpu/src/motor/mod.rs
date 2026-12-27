//! Los motores (gráficos, cómputo y copias) de las gráficas AMD que no son las
//! integradas Renoir y Cezanne: Vega 10 a Navi 48. Una pieza por generación con
//! tablas; no una copia por chip. Datos: `docs/investigacion/externa/I-123.md`.

pub mod hubs;
pub mod microcodigo;
pub mod nbio;
pub mod perfil;
pub mod psp;
