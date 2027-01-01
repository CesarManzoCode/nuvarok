//! Contenido de los archivos: extensiones en línea, normales, preasignadas,
//! huecos y comprimidas (zlib, lzo y zstd), con las sumas de comprobación
//! de los datos; escritura con copia (extensiones nuevas, comprimidas si el
//! nodo o el volumen lo piden) y truncado.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::referencias::Backref;
use crate::{comprimir, lzo, zlib, zstd, AparatoBloques, ErrorArchivos, ErrorBloques, R, Volumen};

/// Lo más que mide (sin comprimir) una extensión comprimida, como en Btrfs.
const MAXIMO_COMPRIMIDA: u64 = 128 * 1024;

/// Nombre del atributo extendido con el que Btrfs guarda el algoritmo de
/// compresión de un nodo.
pub(crate) const ATRIBUTO_COMPRESION: &[u8] = b"btrfs.compression";

/// Lo más que mide el contenido de un archivo guardado en línea (como el
/// `max_inline` predeterminado de Btrfs).
const MAX_EN_LINEA: u64 = 2048;

/// Una extensión de archivo con su posición en el archivo y, si es en línea,
/// sus bytes (tal cual están, quizá comprimidos).
#[derive(Clone, Debug)]
pub(crate) struct Tramo {
    pub desp: u64,
    pub ext: ExtensionArchivo,
    pub en_linea: Vec<u8>,
}

impl Tramo {
    /// Bytes del archivo que cubre.
    pub fn largo(&self) -> u64 {
        if self.ext.tipo == tipo_extension::EN_LINEA {
            self.ext.bytes_ram
        } else {
            self.ext.bytes
        }
    }
    pub fn fin(&self) -> u64 {
        self.desp.saturating_add(self.largo())
    }
    pub fn es_en_linea(&self) -> bool {
        self.ext.tipo == tipo_extension::EN_LINEA
    }
}

fn alinear_abajo(x: u64, a: u64) -> u64 {
    x - x % a
}

fn alinear_arriba(x: u64, a: u64) -> u64 {
    x.div_ceil(a) * a
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Lectura
    // -----------------------------------------------------------------------

    /// Las extensiones del nodo que tocan `[desde, hasta)`.
    pub(crate) fn tramos(&mut self, s: u64, ino: u64, desde: u64, hasta: u64) -> R<Vec<Tramo>> {
        let mut inicio = Clave::nueva(ino, tipo::DATOS, 0);
        if desde > 0 {
            if let Some((k, _)) = self.anterior_o_igual(s, Clave::nueva(ino, tipo::DATOS, desde))? {
                if k.objeto == ino && k.tipo == tipo::DATOS {
                    inicio = k;
                }
            }
        }
        let mut crudos: Vec<(Clave, Vec<u8>)> = Vec::new();
        self.recorrer(s, inicio, &mut |k, d| {
            if k.objeto != ino || k.tipo != tipo::DATOS || k.desp >= hasta {
                return false;
            }
            crudos.push((*k, d.to_vec()));
            true
        })?;
        let mut v = Vec::new();
        for (k, d) in crudos {
            let ext = match ExtensionArchivo::leer(&d) {
                Some(e) => e,
                None => {
                    return Err(self.danado(
                        "extensión de archivo mal formada",
                        ino,
                        format!("el ítem {:?} del subvolumen {} mide {} bytes", k, s, d.len()),
                    ));
                }
            };
            let en_linea = if ext.tipo == tipo_extension::EN_LINEA { d[EXTENSION_ARCHIVO_LINEA..].to_vec() } else { Vec::new() };
            let t = Tramo { desp: k.desp, ext, en_linea };
            if t.fin() > desde {
                v.push(t);
            }
        }
        Ok(v)
    }

    /// El primer tramo de datos desde `desde` de un archivo de tamaño `tam`:
    /// ni lo que falta ni lo preasignado son datos.
    pub(crate) fn tramo_de_datos(&mut self, s: u64, ino: u64, desde: u64, tam: u64) -> R<Option<(u64, u64)>> {
        if desde >= tam {
            return Ok(None);
        }
        let mut clave = Clave::nueva(ino, tipo::DATOS, desde);
        clave = match self.anterior_o_igual(s, clave)? {
            Some((k, _)) if k.objeto == ino && k.tipo == tipo::DATOS => k,
            _ => Clave::nueva(ino, tipo::DATOS, 0),
        };
        let mut tramo: Option<(u64, u64)> = None;
        let mut mal_formada = false;
        self.recorrer(s, clave, &mut |k, d| {
            if k.objeto != ino || k.tipo != tipo::DATOS || k.desp >= tam {
                return false;
            }
            let Some(ext) = ExtensionArchivo::leer(d) else {
                mal_formada = true;
                return false;
            };
            let en_linea = ext.tipo == tipo_extension::EN_LINEA;
            let fin = k.desp.saturating_add(if en_linea { ext.bytes_ram } else { ext.bytes }).min(tam);
            let hueco = ext.tipo == tipo_extension::PREASIGNADA || (!en_linea && ext.disco == 0);
            if fin <= desde {
                return true;
            }
            match &mut tramo {
                Some((_, b)) if hueco || k.desp > *b => false,
                Some((_, b)) => {
                    *b = fin;
                    true
                }
                None => {
                    if !hueco {
                        tramo = Some((k.desp.max(desde), fin));
                    }
                    true
                }
            }
        })?;
        if mal_formada {
            return Err(self.danado("extensión de archivo mal formada", ino, format!("en el subvolumen {}", s)));
        }
        Ok(tramo)
    }

    fn descomprimir(&mut self, algoritmo: u8, datos: &[u8], largo: u64, donde: u64) -> R<Vec<u8>> {
        let limite = largo as usize;
        let r = match algoritmo {
            compresion::ZLIB => zlib::descomprimir(datos, limite),
            compresion::LZO => lzo::descomprimir(datos, limite, self.sector as usize),
            compresion::ZSTD => zstd::descomprimir(datos, limite),
            _ => Err("algoritmo de compresión desconocido"),
        };
        match r {
            Ok(mut v) => {
                v.resize(limite, 0);
                Ok(v)
            }
            Err(m) => Err(self.danado(
                "extensión comprimida que no se puede descomprimir",
                donde,
                format!(
                    "la extensión en {:#x} ({} bytes comprimidos con {}, {} sin comprimir): {}",
                    donde,
                    datos.len(),
                    match algoritmo {
                        compresion::ZLIB => "zlib",
                        compresion::LZO => "lzo",
                        compresion::ZSTD => "zstd",
                        _ => "un algoritmo desconocido",
                    },
                    largo,
                    m
                ),
            )),
        }
    }

    /// Las sumas guardadas de los sectores de `[logico, logico+largo)`.
    pub(crate) fn sumas_de(&mut self, logico: u64, largo: u64) -> R<Vec<Option<Vec<u8>>>> {
        let sector = self.sector;
        let n = (largo / sector) as usize;
        let tam = self.suma.tamano();
        let mut v: Vec<Option<Vec<u8>>> = vec![None; n];
        if !self.raices.contains_key(&objeto::ARBOL_SUMAS) || n == 0 {
            return Ok(v);
        }
        let mut desde = Clave::nueva(objeto::SUMAS, tipo::SUMA, logico);
        if let Some((k, _)) = self.anterior_o_igual(objeto::ARBOL_SUMAS, desde)? {
            if k.objeto == objeto::SUMAS && k.tipo == tipo::SUMA {
                desde = k;
            }
        }
        let fin = logico + largo;
        self.recorrer(objeto::ARBOL_SUMAS, desde, &mut |k, d| {
            if k.objeto != objeto::SUMAS || k.tipo != tipo::SUMA || k.desp >= fin {
                return false;
            }
            let cuantas = d.len() / tam;
            for i in 0..cuantas {
                let pos = k.desp + i as u64 * sector;
                if pos >= logico && pos < fin {
                    v[((pos - logico) / sector) as usize] = Some(d[i * tam..(i + 1) * tam].to_vec());
                }
            }
            true
        })?;
        Ok(v)
    }

    /// Lee `[logico, logico+destino.len())` (alineado a sector) de datos,
    /// comprobando las sumas; si una copia está mal prueba las demás.
    pub(crate) fn leer_datos_disco(&mut self, logico: u64, destino: &mut [u8], verificar: bool, quien: (u64, u64)) -> R<()> {
        let sector = self.sector;
        let sumas = if verificar { self.sumas_de(logico, destino.len() as u64)? } else { Vec::new() };
        let copias = self.copias_de(logico);
        let tam = self.suma.tamano();
        let mut fallas: Vec<alloc::string::String> = Vec::new();
        for copia in 0..copias {
            match self.leer_logico_copia(logico, destino, copia) {
                Ok(_) => {}
                // No es un fallo del aparato: se repite entero cuando llegue.
                Err(ErrorArchivos::Bloques(ErrorBloques::Pendiente)) => return Err(ErrorBloques::Pendiente.into()),
                Err(ErrorArchivos::Bloques(e)) => {
                    fallas.push(format!("copia {}: el aparato falló al leer ({:?})", copia, e));
                    continue;
                }
                Err(e) => return Err(e),
            }
            let mut mala: Option<(u64, Vec<u8>, Vec<u8>)> = None;
            for (i, s) in sumas.iter().enumerate() {
                if let Some(guardada) = s {
                    let ini = i * sector as usize;
                    let calc = self.suma.calcular(&destino[ini..ini + sector as usize]);
                    if calc[..tam] != guardada[..] {
                        mala = Some((logico + i as u64 * sector, guardada.clone(), calc[..tam].to_vec()));
                        break;
                    }
                }
            }
            match mala {
                None => {
                    if !fallas.is_empty() {
                        let aviso = format!(
                            "datos en {:#x} (nodo {} del subvolumen {}): {}; se usó la copia {}, que está bien",
                            logico,
                            quien.1,
                            quien.0,
                            fallas.join("; "),
                            copia
                        );
                        self.avisar(aviso);
                    }
                    return Ok(());
                }
                Some((pos, g, c)) => fallas.push(format!(
                    "copia {}: la suma {} del sector en {:#x} no coincide (guardada {:02x?}, calculada {:02x?})",
                    copia,
                    self.suma.nombre(),
                    pos,
                    g,
                    c
                )),
            }
        }
        Err(self.danado(
            "datos de archivo dañados",
            logico,
            format!("nodo {} del subvolumen {}, datos en {:#x}: {}", quien.1, quien.0, logico, fallas.join("; ")),
        ))
    }

    /// La extensión comprimida entera, descomprimida (con una de memoria).
    fn extension_descomprimida(&mut self, ext: &ExtensionArchivo, verificar: bool, quien: (u64, u64)) -> R<Rc<Vec<u8>>> {
        if let Some((d, c, v)) = &self.descomprimida {
            if *d == ext.disco && *c == ext.compresion && v.len() as u64 == ext.bytes_ram {
                return Ok(v.clone());
            }
        }
        let mut crudo = vec![0u8; ext.bytes_disco as usize];
        self.leer_datos_disco(ext.disco, &mut crudo, verificar, quien)?;
        let v = Rc::new(self.descomprimir(ext.compresion, &crudo, ext.bytes_ram, ext.disco)?);
        self.descomprimida = Some((ext.disco, ext.compresion, v.clone()));
        Ok(v)
    }

    /// El contenido de una extensión en línea, descomprimido.
    pub(crate) fn contenido_en_linea(&mut self, t: &Tramo) -> R<Vec<u8>> {
        if t.ext.compresion == compresion::NINGUNA {
            let mut v = t.en_linea.clone();
            v.resize(t.ext.bytes_ram.max(v.len() as u64) as usize, 0);
            Ok(v)
        } else {
            let datos = t.en_linea.clone();
            self.descomprimir(t.ext.compresion, &datos, t.ext.bytes_ram, t.desp)
        }
    }

    /// Lee del archivo `(s, ino)` de tamaño `tamano` desde `pos`. Lo que
    /// pasa del final no se lee; los huecos leen ceros.
    pub(crate) fn leer_contenido(&mut self, s: u64, ino: u64, inodo: &Inodo, pos: u64, destino: &mut [u8]) -> R<usize> {
        if pos >= inodo.tamano {
            return Ok(0);
        }
        let n = (destino.len() as u64).min(inodo.tamano - pos) as usize;
        let destino = &mut destino[..n];
        destino.fill(0);
        let fin = pos + n as u64;
        let verificar = inodo.banderas & bandera_nodo::SIN_SUMA == 0;
        let sector = self.sector;
        for t in self.tramos(s, ino, pos, fin)? {
            let ini = t.desp.max(pos);
            let tope = t.fin().min(fin);
            if ini >= tope {
                continue;
            }
            let dst = &mut destino[(ini - pos) as usize..(tope - pos) as usize];
            if t.es_en_linea() {
                let c = self.contenido_en_linea(&t)?;
                let a = (ini - t.desp) as usize;
                let b = ((tope - t.desp) as usize).min(c.len());
                if a < b {
                    dst[..b - a].copy_from_slice(&c[a..b]);
                }
                continue;
            }
            if t.ext.tipo == tipo_extension::PREASIGNADA || t.ext.disco == 0 {
                continue;
            }
            if t.ext.compresion != compresion::NINGUNA {
                let c = self.extension_descomprimida(&t.ext, verificar, (s, ino))?;
                let a = (t.ext.desplazamiento + (ini - t.desp)) as usize;
                let b = (a + dst.len()).min(c.len());
                if a < b {
                    dst[..b - a].copy_from_slice(&c[a..b]);
                }
                continue;
            }
            let dir = t.ext.disco + t.ext.desplazamiento + (ini - t.desp);
            let a0 = alinear_abajo(dir, sector);
            let a1 = alinear_arriba(dir + dst.len() as u64, sector).min(t.ext.disco + t.ext.bytes_disco).max(dir + dst.len() as u64);
            if a0 == dir && a1 - a0 == dst.len() as u64 {
                // Pedido de sectores enteros: se lee en el destino, sin copia.
                let verificar_aqui = verificar && (a1 - a0) % sector == 0;
                self.leer_datos_disco(a0, dst, verificar_aqui, (s, ino))?;
                continue;
            }
            let mut buf = vec![0u8; (a1 - a0) as usize];
            let verificar_aqui = verificar && (a1 - a0) % sector == 0;
            self.leer_datos_disco(a0, &mut buf, verificar_aqui, (s, ino))?;
            let o = (dir - a0) as usize;
            dst.copy_from_slice(&buf[o..o + dst.len()]);
        }
        Ok(n)
    }

    // -----------------------------------------------------------------------
    // Sumas de los datos
    // -----------------------------------------------------------------------

    /// Guarda las sumas de los sectores de `datos`, escritos en `logico`.
    fn insertar_sumas(&mut self, logico: u64, datos: &[u8]) -> R<()> {
        if !self.raices.contains_key(&objeto::ARBOL_SUMAS) {
            return Ok(());
        }
        let sector = self.sector as usize;
        let tam = self.suma.tamano();
        let por_item = (self.max_item() / tam).min(datos.len() / sector).max(1);
        let total = datos.len() / sector;
        let mut i = 0usize;
        while i < total {
            let n = por_item.min(total - i);
            let mut v = Vec::with_capacity(n * tam);
            for j in i..i + n {
                let s = self.suma.calcular(&datos[j * sector..(j + 1) * sector]);
                v.extend_from_slice(&s[..tam]);
            }
            let k = Clave::nueva(objeto::SUMAS, tipo::SUMA, logico + (i * sector) as u64);
            self.poner_item(objeto::ARBOL_SUMAS, k, &v)?;
            i += n;
        }
        Ok(())
    }

    /// Borra las sumas de `[logico, logico+largo)`.
    pub(crate) fn borrar_sumas(&mut self, logico: u64, largo: u64) -> R<()> {
        if !self.raices.contains_key(&objeto::ARBOL_SUMAS) || largo == 0 {
            return Ok(());
        }
        let sector = self.sector;
        let tam = self.suma.tamano() as u64;
        let fin = logico + largo;
        let mut desde = Clave::nueva(objeto::SUMAS, tipo::SUMA, logico);
        if let Some((k, _)) = self.anterior_o_igual(objeto::ARBOL_SUMAS, desde)? {
            if k.objeto == objeto::SUMAS && k.tipo == tipo::SUMA {
                desde = k;
            }
        }
        let mut afectados: Vec<(Clave, Vec<u8>)> = Vec::new();
        self.recorrer(objeto::ARBOL_SUMAS, desde, &mut |k, d| {
            if k.objeto != objeto::SUMAS || k.tipo != tipo::SUMA || k.desp >= fin {
                return false;
            }
            let item_fin = k.desp + (d.len() as u64 / tam) * sector;
            if item_fin > logico {
                afectados.push((*k, d.to_vec()));
            }
            true
        })?;
        for (k, d) in afectados {
            let n = d.len() as u64 / tam;
            let item_fin = k.desp + n * sector;
            self.borrar_item(objeto::ARBOL_SUMAS, &k)?;
            if k.desp < logico {
                let cuantas = (logico - k.desp) / sector;
                self.insertar_item(objeto::ARBOL_SUMAS, k, &d[..(cuantas * tam) as usize])?;
            }
            if item_fin > fin {
                let salto = (fin - k.desp) / sector;
                let nk = Clave::nueva(objeto::SUMAS, tipo::SUMA, fin);
                self.insertar_item(objeto::ARBOL_SUMAS, nk, &d[(salto * tam) as usize..])?;
            }
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Escritura
    // -----------------------------------------------------------------------

    /// Quita del archivo las extensiones en `[a, b)`, cortando las que lo
    /// cruzan. Devuelve cuánto cambian los bytes asignados del nodo.
    pub(crate) fn quitar_tramos(&mut self, s: u64, ino: u64, a: u64, b: u64) -> R<i64> {
        let mut delta = 0i64;
        let t_ = self.trans;
        for t in self.tramos(s, ino, a, b)? {
            let (off, fin) = (t.desp, t.fin());
            if fin <= a || off >= b {
                continue;
            }
            let clave = Clave::nueva(ino, tipo::DATOS, off);
            if t.es_en_linea() {
                if a <= off {
                    self.borrar_item(s, &clave)?;
                    delta -= t.largo() as i64;
                } else {
                    // Queda solo lo de antes de `a`.
                    let c = self.contenido_en_linea(&t)?;
                    let queda = (a - off) as usize;
                    let nuevo = extension_en_linea(t_, &c[..queda.min(c.len())]);
                    self.poner_item(s, clave, &nuevo)?;
                    delta -= (t.largo() - queda as u64) as i64;
                }
                continue;
            }
            let disco = t.ext.tiene_disco();
            let cuenta = t.ext.disco != 0;
            let base = off.wrapping_sub(t.ext.desplazamiento);
            let br = Backref::Datos(s, ino, base);
            if off >= a && fin <= b {
                self.borrar_item(s, &clave)?;
                if disco {
                    self.ref_cambiar(t.ext.disco, t.ext.bytes_disco, false, 0, br, -1, false);
                }
                if cuenta {
                    delta -= t.largo() as i64;
                }
            } else if off < a && fin > b {
                let mut izq = t.ext;
                izq.bytes = a - off;
                self.poner_item(s, clave, &izq.a_bytes())?;
                let mut der = t.ext;
                der.desplazamiento = t.ext.desplazamiento + (b - off);
                der.bytes = fin - b;
                self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, b), &der.a_bytes())?;
                if disco {
                    self.ref_cambiar(t.ext.disco, t.ext.bytes_disco, false, 0, br, 1, false);
                }
                if cuenta {
                    delta -= (b - a) as i64;
                }
            } else if off < a {
                let mut izq = t.ext;
                izq.bytes = a - off;
                self.poner_item(s, clave, &izq.a_bytes())?;
                if cuenta {
                    delta -= (fin - a) as i64;
                }
            } else {
                self.borrar_item(s, &clave)?;
                let mut der = t.ext;
                der.desplazamiento = t.ext.desplazamiento + (b - off);
                der.bytes = fin - b;
                self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, b), &der.a_bytes())?;
                if cuenta {
                    delta -= (b - off) as i64;
                }
            }
        }
        Ok(delta)
    }

    /// Un hueco explícito en `[a, b)` (solo en volúmenes sin NO_HOLES).
    fn poner_hueco(&mut self, s: u64, ino: u64, a: u64, b: u64) -> R<()> {
        if b <= a || self.sb.incompat() & incompatible::SIN_HUECOS != 0 {
            return Ok(());
        }
        let e = ExtensionArchivo {
            generacion: self.trans,
            bytes_ram: b - a,
            compresion: 0,
            cifrado: 0,
            otra_codificacion: 0,
            tipo: tipo_extension::NORMAL,
            disco: 0,
            bytes_disco: 0,
            desplazamiento: 0,
            bytes: b - a,
        };
        self.poner_item(s, Clave::nueva(ino, tipo::DATOS, a), &e.a_bytes())
    }

    /// El algoritmo con que se comprime lo que se escribe en el nodo, si se
    /// comprime: el atributo `btrfs.compression` del nodo, si no la bandera
    /// de comprimir (con el algoritmo del volumen o zlib), si no el del
    /// volumen. Nunca en nodos sin sumas o sin copia al escribir, ni con la
    /// bandera de no comprimir.
    pub(crate) fn compresion_para(&mut self, s: u64, ino: u64, inodo: &Inodo) -> R<Option<u8>> {
        if inodo.banderas & (bandera_nodo::SIN_SUMA | bandera_nodo::SIN_COW | bandera_nodo::SIN_COMPRIMIR) != 0 {
            return Ok(None);
        }
        let k = Clave::nueva(ino, tipo::ATRIBUTO_EXT, crate::sumas::hash_nombre(ATRIBUTO_COMPRESION));
        let valor = self.item(s, k)?.and_then(|d| {
            entradas(&d).and_then(|es| es.iter().find(|e| e.nombre == ATRIBUTO_COMPRESION).map(|e| e.datos.to_vec()))
        });
        if let Some(v) = valor {
            let nombre: &[u8] = match v.iter().position(|&c| c == b':') {
                Some(i) => &v[..i],
                None => &v[..],
            };
            return Ok(match nombre {
                b"zlib" => Some(compresion::ZLIB),
                b"lzo" => Some(compresion::LZO),
                b"zstd" => Some(compresion::ZSTD),
                _ => None,
            });
        }
        if inodo.banderas & bandera_nodo::COMPRIMIR != 0 {
            return Ok(Some(self.compresion.unwrap_or(compresion::ZLIB)));
        }
        Ok(self.compresion)
    }

    /// Comprime un pedazo con el algoritmo dado y lo comprueba
    /// descomprimiéndolo. Devuelve los bytes a escribir (completados a
    /// sector) si ocupan menos que el pedazo sin comprimir.
    pub(crate) fn comprimir_extension(&mut self, algoritmo: u8, datos: &[u8]) -> Option<Vec<u8>> {
        let sector = self.sector as usize;
        let c = match algoritmo {
            compresion::ZLIB => comprimir::zlib(datos),
            compresion::LZO => comprimir::lzo(datos, sector),
            compresion::ZSTD => comprimir::zstd(datos),
            _ => return None,
        };
        let alineado = c.len().div_ceil(sector) * sector;
        if alineado >= datos.len() {
            return None;
        }
        let vuelta = match algoritmo {
            compresion::ZLIB => zlib::descomprimir(&c, datos.len()),
            compresion::LZO => lzo::descomprimir(&c, datos.len(), sector),
            _ => zstd::descomprimir(&c, datos.len()),
        };
        match vuelta {
            Ok(v) if v[..] == datos[..] => {}
            otro => {
                // Un compresor que no devuelve lo mismo no se usa: se escribe
                // sin comprimir y se avisa con el detalle.
                let motivo = match otro {
                    Ok(v) => format!("salieron {} bytes distintos", v.len()),
                    Err(m) => format!("{}", m),
                };
                self.avisar(format!(
                    "la compresión {} de {} bytes no se pudo comprobar ({}); se escribió sin comprimir",
                    algoritmo, datos.len(), motivo
                ));
                return None;
            }
        }
        let mut v = c;
        v.resize(alineado, 0);
        Some(v)
    }

    /// Escribe `datos` (alineados a sector) como extensiones nuevas desde la
    /// posición `a` del archivo, comprimidas con `algoritmo` donde ganen
    /// lugar. Devuelve los bytes del archivo que cubren.
    fn escribir_extensiones(&mut self, s: u64, ino: u64, a: u64, datos: &[u8], sumas: bool, algoritmo: Option<u8>) -> R<u64> {
        let mut hecho = 0usize;
        while hecho < datos.len() {
            if let Some(alg) = algoritmo {
                let n = ((datos.len() - hecho) as u64).min(MAXIMO_COMPRIMIDA) as usize;
                let pedazo = &datos[hecho..hecho + n];
                if let Some(c) = self.comprimir_extension(alg, pedazo) {
                    let (disco, largo) = self.asignar(grupo::DATOS, c.len() as u64, self.sector, c.len() as u64)?;
                    let largo = largo.min(c.len() as u64);
                    if let Err(e) = self.reservar_cuota(s, largo) {
                        self.devolver_espacio(disco, largo);
                        return Err(e);
                    }
                    if let Err(e) = self.escribir_logico(disco, &c) {
                        self.devolver_espacio(disco, largo);
                        return Err(e);
                    }
                    if sumas {
                        self.insertar_sumas(disco, &c)?;
                    }
                    let pos = a + hecho as u64;
                    let e = ExtensionArchivo {
                        generacion: self.trans,
                        bytes_ram: n as u64,
                        compresion: alg,
                        cifrado: 0,
                        otra_codificacion: 0,
                        tipo: tipo_extension::NORMAL,
                        disco,
                        bytes_disco: largo,
                        desplazamiento: 0,
                        bytes: n as u64,
                    };
                    self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, pos), &e.a_bytes())?;
                    self.ref_cambiar(disco, largo, false, 0, Backref::Datos(s, ino, pos), 1, true);
                    self.marcar_algoritmo(alg);
                    hecho += n;
                    continue;
                }
            }
            let pide = ((datos.len() - hecho) as u64).min(if algoritmo.is_some() { MAXIMO_COMPRIMIDA } else { EXTENSION_MAXIMA });
            let (disco, largo) = self.asignar_datos(pide)?;
            let largo = largo.min(pide);
            if let Err(e) = self.reservar_cuota(s, largo) {
                self.devolver_espacio(disco, largo);
                return Err(e);
            }
            let pedazo = &datos[hecho..hecho + largo as usize];
            if let Err(e) = self.escribir_logico(disco, pedazo) {
                self.devolver_espacio(disco, largo);
                return Err(e);
            }
            if sumas {
                self.insertar_sumas(disco, pedazo)?;
            }
            let pos = a + hecho as u64;
            let e = ExtensionArchivo {
                generacion: self.trans,
                bytes_ram: largo,
                compresion: 0,
                cifrado: 0,
                otra_codificacion: 0,
                tipo: tipo_extension::NORMAL,
                disco,
                bytes_disco: largo,
                desplazamiento: 0,
                bytes: largo,
            };
            self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, pos), &e.a_bytes())?;
            self.ref_cambiar(disco, largo, false, 0, Backref::Datos(s, ino, pos), 1, true);
            hecho += largo as usize;
        }
        Ok(datos.len() as u64)
    }

    /// Escribe `origen` en `pos` del archivo (una sola operación; quien
    /// llama la reparte en pedazos). Actualiza el nodo en `inodo`.
    pub(crate) fn escribir_contenido(&mut self, s: u64, ino: u64, inodo: &mut Inodo, pos: u64, origen: &[u8]) -> R<()> {
        let sector = self.sector;
        let viejo = inodo.tamano;
        let fin = pos + origen.len() as u64;
        let nuevo_tamano = viejo.max(fin);
        let sumas = inodo.banderas & bandera_nodo::SIN_SUMA == 0;
        let algoritmo = self.compresion_para(s, ino, inodo)?;
        let mut hay_en_linea = self.tramos(s, ino, 0, 1)?.iter().any(|t| t.es_en_linea());
        let max_en_linea = MAX_EN_LINEA.min(sector - 1).min((self.max_item() - EXTENSION_ARCHIVO_LINEA) as u64);
        if nuevo_tamano <= max_en_linea {
            // Todo el archivo cabe en línea.
            let mut c = vec![0u8; viejo as usize];
            self.leer_contenido(s, ino, inodo, 0, &mut c)?;
            c.resize(nuevo_tamano as usize, 0);
            c[pos as usize..fin as usize].copy_from_slice(origen);
            let delta = self.quitar_tramos(s, ino, 0, u64::MAX)?;
            let item = extension_en_linea(self.trans, &c);
            self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, 0), &item)?;
            inodo.nbytes = (inodo.nbytes as i64 + delta).max(0) as u64 + nuevo_tamano;
            inodo.tamano = nuevo_tamano;
            return Ok(());
        }
        if hay_en_linea && pos >= sector {
            // Lo que estaba en línea pasa a un sector propio, y lo nuevo se
            // escribe aparte (con un hueco en medio si lo hay).
            let mut primero = vec![0u8; sector as usize];
            let n = viejo.min(sector) as usize;
            self.leer_contenido(s, ino, inodo, 0, &mut primero[..n])?;
            let mut delta = self.quitar_tramos(s, ino, 0, sector)?;
            delta += self.escribir_extensiones(s, ino, 0, &primero, sumas, algoritmo)? as i64;
            inodo.nbytes = (inodo.nbytes as i64 + delta).max(0) as u64;
            hay_en_linea = false;
        }
        let a = if hay_en_linea { 0 } else { alinear_abajo(pos, sector) };
        let b = alinear_arriba(fin, sector);
        let mut buf = vec![0u8; (b - a) as usize];
        // Lo que ya había en los sectores de los bordes.
        if hay_en_linea {
            let n = viejo.min(sector) as usize;
            self.leer_contenido(s, ino, inodo, 0, &mut buf[..n])?;
        } else if pos > a {
            let n = sector as usize;
            self.leer_contenido(s, ino, inodo, a, &mut buf[..n])?;
        }
        if fin < b && b - sector >= a && !(hay_en_linea && b - sector == 0) {
            let o = (b - sector - a) as usize;
            let mut tmp = vec![0u8; sector as usize];
            self.leer_contenido(s, ino, inodo, b - sector, &mut tmp)?;
            buf[o..o + sector as usize].copy_from_slice(&tmp);
        }
        buf[(pos - a) as usize..(fin - a) as usize].copy_from_slice(origen);
        let mut delta = self.quitar_tramos(s, ino, a, b)?;
        // Hueco explícito entre el final viejo y lo nuevo.
        let fin_viejo = alinear_arriba(viejo, sector);
        if a > fin_viejo {
            self.poner_hueco(s, ino, fin_viejo, a)?;
        }
        delta += self.escribir_extensiones(s, ino, a, &buf, sumas, algoritmo)? as i64;
        inodo.nbytes = (inodo.nbytes as i64 + delta).max(0) as u64;
        inodo.tamano = nuevo_tamano;
        Ok(())
    }

    /// Pone en cero lo que haya después de `tamano` en su último sector, si
    /// ese sector tiene datos en el disco.
    fn cola_en_cero(&mut self, s: u64, ino: u64, inodo: &mut Inodo, tamano: u64) -> R<()> {
        let sector = self.sector;
        if tamano % sector == 0 {
            return Ok(());
        }
        let s0 = alinear_abajo(tamano, sector);
        let tiene = self
            .tramos(s, ino, s0, s0 + sector)?
            .iter()
            .any(|t| !t.es_en_linea() && t.ext.tipo == tipo_extension::NORMAL && t.ext.disco != 0 && t.desp < s0 + sector && t.fin() > s0);
        if !tiene {
            return Ok(());
        }
        let mut buf = vec![0u8; sector as usize];
        let mut vista = *inodo;
        vista.tamano = tamano;
        self.leer_contenido(s, ino, &vista, s0, &mut buf)?;
        let mut delta = self.quitar_tramos(s, ino, s0, s0 + sector)?;
        let sumas = inodo.banderas & bandera_nodo::SIN_SUMA == 0;
        let algoritmo = self.compresion_para(s, ino, inodo)?;
        delta += self.escribir_extensiones(s, ino, s0, &buf, sumas, algoritmo)? as i64;
        inodo.nbytes = (inodo.nbytes as i64 + delta).max(0) as u64;
        Ok(())
    }

    /// Cambia el tamaño del archivo.
    pub(crate) fn truncar_contenido(&mut self, s: u64, ino: u64, inodo: &mut Inodo, nuevo: u64) -> R<()> {
        let sector = self.sector;
        let viejo = inodo.tamano;
        if nuevo < viejo {
            let en_linea = self.tramos(s, ino, 0, 1)?.iter().any(|t| t.es_en_linea());
            if !en_linea {
                self.cola_en_cero(s, ino, inodo, nuevo)?;
            }
            let desde = if en_linea { nuevo } else { alinear_arriba(nuevo, sector) };
            let delta = self.quitar_tramos(s, ino, desde, u64::MAX)?;
            inodo.nbytes = (inodo.nbytes as i64 + delta).max(0) as u64;
        } else if nuevo > viejo {
            self.cola_en_cero(s, ino, inodo, viejo)?;
            let a = alinear_arriba(viejo, sector);
            let b = alinear_arriba(nuevo, sector);
            if b > a {
                self.poner_hueco(s, ino, a, b)?;
            }
        }
        inodo.tamano = nuevo;
        Ok(())
    }
}
