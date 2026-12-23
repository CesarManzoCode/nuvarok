//! Lectura de la línea de opciones de arranque (`\\NUVAROK\\OPCIONES.TXT`), igual
//! en el cargador y en el núcleo.
//!
//! El texto se separa por espacios en blanco; cada elemento es una bandera
//! (`depurar`) o un par `clave=valor` (`cpus=4`). Si una clave se repite, gana
//! la última.

/// Valor de la opción `nombre=valor`. `None` si no está o si se escribió como
/// bandera sin valor.
pub fn opcion<'a>(texto: &'a str, nombre: &str) -> Option<&'a str> {
    let pares = texto.split_ascii_whitespace().filter_map(|e| e.split_once('='));
    pares.filter(|(clave, _)| *clave == nombre).last().map(|(_, valor)| valor)
}

/// Si la bandera está encendida: aparece sola (`depurar`) o con un valor
/// afirmativo (`depurar=si`, `depurar=1`, `depurar=true`); con otro valor queda
/// apagada.
pub fn bandera(texto: &str, nombre: &str) -> bool {
    let mut encendida = false;
    for elemento in texto.split_ascii_whitespace() {
        match elemento.split_once('=') {
            None if elemento == nombre => encendida = true,
            Some((clave, valor)) if clave == nombre => encendida = matches!(valor, "si" | "1" | "true"),
            _ => {}
        }
    }
    encendida
}
