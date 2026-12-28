//! El motor de pantalla: `v2_1` lo maneja entero y `vista` le muestra los de
//! las demás versiones con sus mismas direcciones, según `tabla`; en qué se
//! distingue cada una está en `generacion`.

pub mod generacion;
pub mod relojes;
mod tabla;
pub mod v2_1;
pub mod vista;
