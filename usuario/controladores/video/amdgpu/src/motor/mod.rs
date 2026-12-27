//! Los motores (gráficos, cómputo y copias) de las gráficas AMD que no son las
//! integradas Renoir y Cezanne: Vega 10 a Navi 48. Una pieza por generación con
//! tablas; no una copia por chip. Datos: `docs/investigacion/externa/I-123.md`.

pub mod acceso;
pub mod colas;
pub mod conjunto;
pub mod dorados;
pub mod energia;
pub mod generacion;
pub mod gfx;
pub mod hubs;
pub mod limpio;
pub mod mes;
pub mod microcodigo;
pub mod motores;
pub mod nbio;
pub mod paquetes;
pub mod perfil;
pub mod psp;
pub mod sdma;
pub mod tablas;
pub mod tarjeta;
