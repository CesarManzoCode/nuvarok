//! Línea de opciones del núcleo.
//!
//! El cargador deja en `InfoArranque.opciones` un texto UTF-8 terminado en 0.
//! Se separa por espacios en blanco; cada elemento es una bandera (`depurar`)
//! o un par `clave=valor` (`cpus=4`). Si una clave se repite, gana la última.
//!
//! Las opciones que el núcleo reconoce están en la declaración `registro`.

use comun::arranque::{InfoArranque, LARGO_OPCIONES};

use crate::sinc::Una;

/// Copia de la línea de opciones, validada como UTF-8.
struct Opciones {
    datos: [u8; LARGO_OPCIONES],
    largo: usize,
}

impl Opciones {
    fn texto(&self) -> &str {
        // El constructor solo deja en `largo` un prefijo UTF-8 válido, así que
        // el respaldo vacío no se alcanza nunca.
        core::str::from_utf8(&self.datos[..self.largo]).unwrap_or("")
    }
}

static OPCIONES: Una<Opciones> = Una::new();

/// Copia la línea de opciones que dejó el cargador. Se llama una sola vez,
/// antes de cualquier otra pieza que lea opciones. Una segunda llamada no
/// cambia nada.
pub fn iniciar(info: &InfoArranque) {
    let origen = &info.opciones;
    let mut largo = origen.iter().position(|&b| b == 0).unwrap_or(LARGO_OPCIONES);
    // Si hay bytes que no son UTF-8, se conserva solo el prefijo válido.
    if let Err(error) = core::str::from_utf8(&origen[..largo]) {
        largo = error.valid_up_to();
    }
    let mut datos = [0u8; LARGO_OPCIONES];
    datos[..largo].copy_from_slice(&origen[..largo]);
    if OPCIONES.intentar_obtener().is_none() {
        let _ = OPCIONES.iniciar(Opciones { datos, largo });
    }
}

/// La línea completa de opciones (vacía si aún no se inició).
pub fn texto() -> &'static str {
    match OPCIONES.intentar_obtener() {
        Some(opciones) => opciones.texto(),
        None => "",
    }
}

/// Valor de la opción `nombre=valor`. Devuelve `None` si no está o si se
/// escribió como bandera sin valor. Si se repite, devuelve la última.
pub fn opcion(nombre: &str) -> Option<&'static str> {
    let mut encontrada = None;
    for elemento in texto().split_ascii_whitespace() {
        if let Some((clave, valor)) = elemento.split_once('=') {
            if clave == nombre {
                encontrada = Some(valor);
            }
        }
    }
    encontrada
}

/// Valor numérico decimal de la opción (`cpus=4`). `None` si falta o no es un número.
pub fn opcion_numero(nombre: &str) -> Option<u64> {
    opcion(nombre)?.parse::<u64>().ok()
}

/// Si la bandera está encendida: aparece sola (`depurar`) o con un valor
/// afirmativo (`depurar=si`, `depurar=1`, `depurar=true`). `depurar=no`, `=0`
/// o `=false` la apagan. Si se repite, gana la última mención.
pub fn bandera(nombre: &str) -> bool {
    let mut encendida = false;
    for elemento in texto().split_ascii_whitespace() {
        match elemento.split_once('=') {
            None => {
                if elemento == nombre {
                    encendida = true;
                }
            }
            Some((clave, valor)) => {
                if clave == nombre {
                    encendida = matches!(valor, "si" | "1" | "true");
                }
            }
        }
    }
    encendida
}
