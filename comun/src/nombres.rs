//! Traducción de nombres de símbolos de Rust a forma legible, sin memoria dinámica.
//!
//! Entiende el esquema «legacy» (`_ZN…E`, con el hash `17h<16 hexadecimales>E`
//! al final, que se omite) y el esquema v0 (`_R…`) para rutas, genéricos y
//! tipos sencillos. Lo que no reconoce se escribe tal cual.

use core::fmt::{self, Write};

/// Escribe `nombre` en forma legible. Si no reconoce el formato, lo escribe sin cambios.
pub fn escribir_legible(nombre: &str, salida: &mut dyn Write) -> fmt::Result {
    let nombre_base = recortar_sufijo(nombre);
    if let Some(cuerpo) = nombre_base.strip_prefix("_ZN").or_else(|| nombre_base.strip_prefix("ZN")) {
        if let Some(componentes) = validar_legacy(cuerpo) {
            return escribir_legacy(cuerpo, componentes, salida);
        }
    } else if let Some(cuerpo) = nombre_base.strip_prefix("_R") {
        let mut nulo = Nulo;
        if V0::nuevo(cuerpo, &mut nulo).imprimir_simbolo() {
            return V0::nuevo(cuerpo, salida).imprimir_simbolo_escribiendo();
        }
    }
    salida.write_str(nombre)
}

/// Quita un sufijo como `.llvm.123` que el compilador agrega a veces.
fn recortar_sufijo(nombre: &str) -> &str {
    match nombre.find(".llvm.") {
        Some(posicion) => &nombre[..posicion],
        None => nombre,
    }
}

// ---------------------------------------------------------------------------
// Esquema legacy
// ---------------------------------------------------------------------------

/// Toma un componente `<largo><texto>` del inicio de `resto`.
fn siguiente_componente(resto: &str) -> Option<(&str, &str)> {
    let digitos = resto.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digitos == 0 {
        return None;
    }
    let largo: usize = resto[..digitos].parse().ok()?;
    let despues = &resto[digitos..];
    if largo == 0 {
        return None;
    }
    let texto = despues.get(..largo)?;
    Some((texto, &despues[largo..]))
}

/// Comprueba que `cuerpo` sea `componentes… E` y devuelve cuántos componentes tiene.
fn validar_legacy(cuerpo: &str) -> Option<usize> {
    let mut resto = cuerpo;
    let mut cantidad = 0usize;
    loop {
        if let Some(despues) = resto.strip_prefix('E') {
            if cantidad == 0 || !(despues.is_empty() || despues.starts_with('.')) {
                return None;
            }
            return Some(cantidad);
        }
        let (_, siguiente) = siguiente_componente(resto)?;
        cantidad += 1;
        resto = siguiente;
    }
}

/// ¿El componente es el hash `h` + 16 hexadecimales?
fn es_hash(componente: &str) -> bool {
    let bytes = componente.as_bytes();
    bytes.len() == 17 && bytes[0] == b'h' && bytes[1..].iter().all(|b| b.is_ascii_hexdigit())
}

fn escribir_legacy(cuerpo: &str, componentes: usize, salida: &mut dyn Write) -> fmt::Result {
    let mut resto = cuerpo;
    for indice in 0..componentes {
        let Some((texto, siguiente)) = siguiente_componente(resto) else {
            break;
        };
        resto = siguiente;
        if indice + 1 == componentes && componentes > 1 && es_hash(texto) {
            break;
        }
        if indice > 0 {
            salida.write_str("::")?;
        }
        escribir_identificador_legacy(texto, salida)?;
    }
    Ok(())
}

/// Valor de un escape `$…$` del esquema legacy.
fn escape_legacy(codigo: &str) -> Option<char> {
    Some(match codigo {
        "SP" => '@',
        "BP" => '*',
        "RF" => '&',
        "LT" => '<',
        "GT" => '>',
        "LP" => '(',
        "RP" => ')',
        "C" => ',',
        _ => {
            let hexa = codigo.strip_prefix('u')?;
            if hexa.is_empty() || hexa.len() > 6 {
                return None;
            }
            let mut valor = 0u32;
            for b in hexa.bytes() {
                valor = valor * 16 + (b as char).to_digit(16)?;
            }
            char::from_u32(valor)?
        }
    })
}

fn escribir_identificador_legacy(identificador: &str, salida: &mut dyn Write) -> fmt::Result {
    // Un `_` inicial seguido de `$` solo evita que el nombre empiece con `$`.
    let texto = if identificador.starts_with("_$") { &identificador[1..] } else { identificador };
    let bytes = texto.as_bytes();
    let mut inicio = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let cierre = bytes[i + 1..].iter().position(|&b| b == b'$').map(|p| p + i + 1);
            if let Some(cierre) = cierre {
                if let Some(c) = escape_legacy(&texto[i + 1..cierre]) {
                    salida.write_str(&texto[inicio..i])?;
                    salida.write_char(c)?;
                    i = cierre + 1;
                    inicio = i;
                    continue;
                }
            }
        } else if bytes[i] == b'.' && bytes.get(i + 1) == Some(&b'.') {
            salida.write_str(&texto[inicio..i])?;
            salida.write_str("::")?;
            i += 2;
            inicio = i;
            continue;
        }
        i += 1;
    }
    salida.write_str(&texto[inicio..])
}

// ---------------------------------------------------------------------------
// Esquema v0
// ---------------------------------------------------------------------------

/// Salida que descarta todo: sirve para validar antes de escribir.
struct Nulo;

impl Write for Nulo {
    fn write_str(&mut self, _: &str) -> fmt::Result {
        Ok(())
    }
}

/// Profundidad máxima de recursión (rutas, tipos y referencias hacia atrás).
const PROFUNDIDAD_MAXIMA: u32 = 24;

/// Analizador e impresor del esquema v0. Los métodos devuelven `false` si el
/// nombre no tiene el formato esperado o si la salida falló.
struct V0<'a, 'b> {
    entrada: &'a [u8],
    posicion: usize,
    salida: &'b mut dyn Write,
    profundidad: u32,
    /// Mientras sea mayor que cero no se escribe nada (se recorre en silencio).
    silencio: u32,
    error_escritura: bool,
}

impl<'a, 'b> V0<'a, 'b> {
    fn nuevo(cuerpo: &'a str, salida: &'b mut dyn Write) -> V0<'a, 'b> {
        V0 { entrada: cuerpo.as_bytes(), posicion: 0, salida, profundidad: 0, silencio: 0, error_escritura: false }
    }

    /// Valida el nombre (la salida debe ser `Nulo`).
    fn imprimir_simbolo(&mut self) -> bool {
        self.simbolo()
    }

    /// Imprime el nombre de verdad; devuelve el resultado de escritura.
    fn imprimir_simbolo_escribiendo(&mut self) -> fmt::Result {
        if self.simbolo() && !self.error_escritura { Ok(()) } else { Err(fmt::Error) }
    }

    fn simbolo(&mut self) -> bool {
        // Versión opcional: dígitos decimales.
        while self.mirar().is_some_and(|b| b.is_ascii_digit()) {
            self.posicion += 1;
        }
        self.camino()
    }

    fn mirar(&self) -> Option<u8> {
        self.entrada.get(self.posicion).copied()
    }

    fn tomar(&mut self) -> Option<u8> {
        let b = self.mirar()?;
        self.posicion += 1;
        Some(b)
    }

    fn escribir(&mut self, texto: &str) -> bool {
        if self.silencio > 0 {
            return true;
        }
        if self.salida.write_str(texto).is_err() {
            self.error_escritura = true;
            return false;
        }
        true
    }

    fn escribir_bytes(&mut self, bytes: &[u8]) -> bool {
        match core::str::from_utf8(bytes) {
            Ok(texto) => self.escribir(texto),
            Err(_) => false,
        }
    }

    fn escribir_numero(&mut self, mut valor: u64) -> bool {
        let mut buffer = [0u8; 20];
        let mut i = buffer.len();
        loop {
            i -= 1;
            buffer[i] = b'0' + (valor % 10) as u8;
            valor /= 10;
            if valor == 0 {
                break;
            }
        }
        self.escribir_bytes(&buffer[i..])
    }

    /// Número en base 62 terminado en `_`: `_` solo es 0 y `n_` es n + 1.
    fn base62(&mut self) -> Option<u64> {
        if self.mirar() == Some(b'_') {
            self.posicion += 1;
            return Some(0);
        }
        let mut valor = 0u64;
        loop {
            let b = self.tomar()?;
            let digito = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'z' => b - b'a' + 10,
                b'A'..=b'Z' => b - b'A' + 36,
                b'_' => return valor.checked_add(1),
                _ => return None,
            };
            valor = valor.checked_mul(62)?.checked_add(digito as u64)?;
        }
    }

    /// Disambiguador opcional `s<base62>_`; devuelve su valor (0 si no hay).
    fn disambiguador(&mut self) -> Option<u64> {
        if self.mirar() == Some(b's') {
            self.posicion += 1;
            return self.base62();
        }
        Some(0)
    }

    fn numero_decimal(&mut self) -> Option<usize> {
        let inicio = self.posicion;
        while self.mirar().is_some_and(|b| b.is_ascii_digit()) {
            self.posicion += 1;
        }
        if inicio == self.posicion {
            return None;
        }
        core::str::from_utf8(&self.entrada[inicio..self.posicion]).ok()?.parse().ok()
    }

    /// Identificador `[disambiguador] [u] <largo> [_] <bytes>`: devuelve sus
    /// bytes y el disambiguador. No admite el prefijo `u` (punycode).
    fn identificador(&mut self) -> Option<(&'a [u8], u64)> {
        let disambiguador = self.disambiguador()?;
        if self.mirar() == Some(b'u') {
            return None;
        }
        let largo = self.numero_decimal()?;
        if self.mirar() == Some(b'_') {
            self.posicion += 1;
        }
        let fin = self.posicion.checked_add(largo)?;
        let bytes = self.entrada.get(self.posicion..fin)?;
        self.posicion = fin;
        Some((bytes, disambiguador))
    }

    /// Entra en un nivel de recursión; `false` si ya hay demasiados.
    fn entrar(&mut self) -> bool {
        if self.profundidad >= PROFUNDIDAD_MAXIMA {
            return false;
        }
        self.profundidad += 1;
        true
    }

    fn salir(&mut self) {
        self.profundidad -= 1;
    }

    /// Ejecuta `f` desde la posición de una referencia hacia atrás (`B…_`),
    /// y luego vuelve a donde estaba.
    fn referencia_atras<F: FnOnce(&mut Self) -> bool>(&mut self, f: F) -> bool {
        let Some(desplazamiento) = self.base62() else { return false };
        let Ok(destino) = usize::try_from(desplazamiento) else { return false };
        // La referencia solo puede apuntar hacia atrás, antes de la `B`.
        if destino >= self.posicion.saturating_sub(1) {
            return false;
        }
        let guardada = self.posicion;
        self.posicion = destino;
        let resultado = if self.entrar() {
            let r = f(self);
            self.salir();
            r
        } else {
            false
        };
        self.posicion = guardada;
        resultado
    }

    /// Un camino: raíz de crate, anidado, genérico, método de impl o impl de rasgo.
    fn camino(&mut self) -> bool {
        if !self.entrar() {
            return false;
        }
        let resultado = self.camino_interno();
        self.salir();
        resultado
    }

    fn camino_interno(&mut self) -> bool {
        match self.tomar() {
            Some(b'C') => match self.identificador() {
                Some((nombre, _)) => self.escribir_bytes(nombre),
                None => false,
            },
            Some(b'N') => {
                let Some(espacio) = self.tomar() else { return false };
                if !self.camino() {
                    return false;
                }
                let Some((nombre, disambiguador)) = self.identificador() else { return false };
                match espacio {
                    b'C' => {
                        if !self.escribir("::{closure") {
                            return false;
                        }
                        if !nombre.is_empty() {
                            if !self.escribir(":") || !self.escribir_bytes(nombre) {
                                return false;
                            }
                        }
                        self.escribir("#") && self.escribir_numero(disambiguador) && self.escribir("}")
                    }
                    b'S' => {
                        self.escribir("::{shim:") && self.escribir_bytes(nombre) && self.escribir("}")
                    }
                    b'A'..=b'Z' => false,
                    _ => self.escribir("::") && self.escribir_bytes(nombre),
                }
            }
            Some(b'I') => {
                if !self.camino() {
                    return false;
                }
                if self.mirar() == Some(b'E') {
                    self.posicion += 1;
                    return true;
                }
                if !self.escribir("::<") {
                    return false;
                }
                let mut primero = true;
                while self.mirar() != Some(b'E') {
                    if self.mirar().is_none() {
                        return false;
                    }
                    if !primero && !self.escribir(", ") {
                        return false;
                    }
                    primero = false;
                    if !self.argumento() {
                        return false;
                    }
                }
                self.posicion += 1;
                self.escribir(">")
            }
            Some(b'M') => {
                // Método propio de un tipo: <impl-ruta><tipo>
                if self.disambiguador().is_none() || !self.saltar_camino() {
                    return false;
                }
                self.escribir("<") && self.tipo() && self.escribir(">")
            }
            Some(b'X') => {
                // Impl de rasgo: <impl-ruta><tipo><rasgo>
                if self.disambiguador().is_none() || !self.saltar_camino() {
                    return false;
                }
                self.escribir("<") && self.tipo() && self.escribir(" as ") && self.camino() && self.escribir(">")
            }
            Some(b'Y') => {
                self.escribir("<") && self.tipo() && self.escribir(" as ") && self.camino() && self.escribir(">")
            }
            Some(b'B') => self.referencia_atras(|este| este.camino()),
            _ => false,
        }
    }

    /// Recorre un camino sin imprimirlo (el padre de un impl no se muestra).
    fn saltar_camino(&mut self) -> bool {
        self.silencio += 1;
        let resultado = self.camino();
        self.silencio -= 1;
        resultado
    }

    /// Argumento genérico: un tipo, o una constante `K<tipo><valor>_`.
    fn argumento(&mut self) -> bool {
        if self.mirar() == Some(b'K') {
            self.posicion += 1;
            return self.constante();
        }
        self.tipo()
    }

    /// Constante: tipo entero y valor en hexadecimal terminado en `_`
    /// (`n` antes del valor indica negativo).
    fn constante(&mut self) -> bool {
        if self.mirar() == Some(b'B') {
            self.posicion += 1;
            return self.referencia_atras(|este| este.constante());
        }
        let Some(tipo) = self.tomar() else { return false };
        if !matches!(tipo, b'a' | b'h' | b'i' | b'j' | b'l' | b'm' | b'n' | b'o' | b's' | b't' | b'x' | b'y' | b'b' | b'c')
        {
            return false;
        }
        if self.mirar() == Some(b'p') {
            self.posicion += 1;
            return self.escribir("_");
        }
        let negativo = self.mirar() == Some(b'n');
        if negativo {
            self.posicion += 1;
        }
        let inicio = self.posicion;
        while self.mirar().is_some_and(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            self.posicion += 1;
        }
        if self.tomar() != Some(b'_') {
            return false;
        }
        let digitos = &self.entrada[inicio..self.posicion - 1];
        let mut valor = 0u64;
        for &d in digitos {
            let nibble = (d as char).to_digit(16).unwrap_or(0) as u64;
            valor = match valor.checked_mul(16).and_then(|v| v.checked_add(nibble)) {
                Some(v) => v,
                None => return false,
            };
        }
        if negativo && !self.escribir("-") {
            return false;
        }
        self.escribir_numero(valor)
    }

    fn tipo(&mut self) -> bool {
        if !self.entrar() {
            return false;
        }
        let resultado = self.tipo_interno();
        self.salir();
        resultado
    }

    fn tipo_interno(&mut self) -> bool {
        let Some(letra) = self.mirar() else { return false };
        let basico = match letra {
            b'a' => Some("i8"),
            b'b' => Some("bool"),
            b'c' => Some("char"),
            b'd' => Some("f64"),
            b'e' => Some("str"),
            b'f' => Some("f32"),
            b'h' => Some("u8"),
            b'i' => Some("isize"),
            b'j' => Some("usize"),
            b'l' => Some("i32"),
            b'm' => Some("u32"),
            b'n' => Some("i128"),
            b'o' => Some("u128"),
            b's' => Some("i16"),
            b't' => Some("u16"),
            b'u' => Some("()"),
            b'v' => Some("..."),
            b'x' => Some("i64"),
            b'y' => Some("u64"),
            b'z' => Some("!"),
            b'p' => Some("_"),
            _ => None,
        };
        if let Some(nombre) = basico {
            self.posicion += 1;
            return self.escribir(nombre);
        }
        self.posicion += 1;
        match letra {
            b'R' => self.escribir("&") && self.tipo(),
            b'Q' => self.escribir("&mut ") && self.tipo(),
            b'P' => self.escribir("*const ") && self.tipo(),
            b'O' => self.escribir("*mut ") && self.tipo(),
            b'S' => self.escribir("[") && self.tipo() && self.escribir("]"),
            b'A' => {
                if !self.escribir("[") || !self.tipo() || !self.escribir("; ") {
                    return false;
                }
                self.constante() && self.escribir("]")
            }
            b'T' => {
                if !self.escribir("(") {
                    return false;
                }
                let mut primero = true;
                let mut cantidad = 0;
                while self.mirar() != Some(b'E') {
                    if self.mirar().is_none() {
                        return false;
                    }
                    if !primero && !self.escribir(", ") {
                        return false;
                    }
                    primero = false;
                    cantidad += 1;
                    if !self.tipo() {
                        return false;
                    }
                }
                self.posicion += 1;
                if cantidad == 1 && !self.escribir(",") {
                    return false;
                }
                self.escribir(")")
            }
            b'B' => self.referencia_atras(|este| este.tipo()),
            b'C' | b'N' | b'I' | b'M' | b'X' | b'Y' => {
                self.posicion -= 1;
                self.camino()
            }
            _ => false,
        }
    }
}
