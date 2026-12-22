//! Atributos extendidos (xattr): pares nombre-valor de un nodo. Viven en el
//! espacio que sobra dentro del nodo (después de los campos extra) y, si no
//! caben ahí, en un bloque propio que el nodo señala (`i_file_acl`). Un bloque
//! de atributos puede estar compartido por varios nodos (cuenta de
//! referencias); modificarlo sin escribirlo en los demás exige copiarlo antes.
//!
//! Formato: el área del nodo empieza con la firma `0xEA020000`, siguen las
//! entradas (16 bytes de cabecera más el nombre, alineadas a 4), una marca de
//! fin de cuatro ceros y, desde el final hacia atrás, los valores. El bloque
//! tiene además una cabecera de 32 bytes (firma, referencias, hash y suma).
//! Los desplazamientos de los valores se cuentan desde la primera entrada en
//! el nodo y desde el comienzo del bloque en el bloque.
//!
//! Los valores guardados en un nodo aparte (`ea_inode`) se leen, pero un
//! volumen con esa característica se monta de solo lectura.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::formato::*;
use crate::volumen::{R, Volumen};

const CABECERA_ENTRADA: usize = 16;
const CABECERA_BLOQUE: usize = 32;

/// Un atributo extendido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Atributo {
    /// Prefijo codificado (1 = «user.», 2 y 3 = ACL, 4 = «trusted.»,
    /// 6 = «security.», 7 = «system.»).
    pub indice: u8,
    pub nombre: Vec<u8>,
    pub valor: Vec<u8>,
    /// Si el valor vive en otro nodo (`ea_inode`): su número.
    pub nodo_valor: u32,
}

impl Atributo {
    /// El nombre completo con su prefijo, como lo ve quien lista atributos.
    pub fn nombre_completo(&self) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(prefijo_de_indice(self.indice).as_bytes());
        v.extend_from_slice(&self.nombre);
        v
    }
}

fn prefijo_de_indice(i: u8) -> &'static str {
    match i {
        1 => "user.",
        2 => "system.posix_acl_access",
        3 => "system.posix_acl_default",
        4 => "trusted.",
        6 => "security.",
        7 => "system.",
        8 => "system.richacl",
        _ => "?.",
    }
}

/// Separa un nombre completo en (índice, resto).
pub fn separar_nombre(completo: &[u8]) -> Option<(u8, &[u8])> {
    const TABLA: [(&str, u8); 7] = [
        ("system.posix_acl_access", 2),
        ("system.posix_acl_default", 3),
        ("system.richacl", 8),
        ("user.", 1),
        ("trusted.", 4),
        ("security.", 6),
        ("system.", 7),
    ];
    for (p, i) in TABLA {
        if completo.starts_with(p.as_bytes()) {
            let resto = &completo[p.len()..];
            if (i == 2 || i == 3 || i == 8) && !resto.is_empty() {
                continue;
            }
            return Some((i, resto));
        }
    }
    None
}

fn hash_entrada(nombre: &[u8], valor: &[u8]) -> u32 {
    let mut h: u32 = 0;
    for &c in nombre {
        h = (h << 5) ^ (h >> 27) ^ (c as i8 as i32 as u32);
    }
    let mut i = 0;
    while i < valor.len() {
        let mut w = [0u8; 4];
        let n = (valor.len() - i).min(4);
        w[..n].copy_from_slice(&valor[i..i + n]);
        h = (h << 16) ^ (h >> 16) ^ u32::from_le_bytes(w);
        i += 4;
    }
    h
}

pub(crate) fn largo_entrada_attr(nombre: usize) -> usize {
    (CABECERA_ENTRADA + nombre + 3) & !3
}

pub(crate) fn largo_valor(v: usize) -> usize {
    (v + 3) & !3
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Lectura
    // -----------------------------------------------------------------------

    /// Interpreta una región de entradas. `region` empieza en la primera
    /// entrada; `base_valores` es el desplazamiento al que se refieren los
    /// `value_offs`, relativo al comienzo de `region`.
    fn atr_interpretar(&mut self, region: &[u8], base_valores: isize, quien: u64) -> R<Vec<Atributo>> {
        let mut salida = Vec::new();
        let mut p = 0usize;
        loop {
            if p + 4 > region.len() {
                break;
            }
            if l32(region, p) == 0 {
                break;
            }
            if p + CABECERA_ENTRADA > region.len() {
                return Err(self.dano("entrada de atributo cortada", quien, CABECERA_ENTRADA as u64, (region.len() - p) as u64));
            }
            let nl = region[p] as usize;
            let indice = region[p + 1];
            let desp = l16(region, p + 2) as isize;
            let nodo_valor = l32(region, p + 4);
            let tam = l32(region, p + 8) as usize;
            if p + CABECERA_ENTRADA + nl > region.len() {
                return Err(self.dano("nombre de atributo cortado", quien, nl as u64, (region.len() - p) as u64));
            }
            let nombre = region[p + CABECERA_ENTRADA..p + CABECERA_ENTRADA + nl].to_vec();
            let valor;
            if nodo_valor != 0 {
                let ea = self.leer_inodo_crudo(nodo_valor)?;
                let mut v = vec![0u8; tam];
                let n = self.leer_contenido(&ea, 0, &mut v)?;
                v.truncate(n);
                valor = v;
            } else if tam == 0 {
                valor = Vec::new();
            } else {
                let ini = desp + base_valores;
                if ini < 0 || ini as usize + tam > region.len() {
                    return Err(self.dano("valor de atributo fuera de su región", quien, region.len() as u64, (ini.max(0) as usize + tam) as u64));
                }
                valor = region[ini as usize..ini as usize + tam].to_vec();
            }
            salida.push(Atributo { indice, nombre, valor, nodo_valor });
            p += largo_entrada_attr(nl);
        }
        Ok(salida)
    }

    pub(crate) fn atr_area_nodo(&self, ino: &Inodo) -> Option<(usize, usize)> {
        let ini = TAM_INODO_BASE + ino.extra_isize();
        if self.g.tam_inodo <= ini + 4 {
            return None;
        }
        Some((ini, self.g.tam_inodo))
    }

    /// Los atributos que están dentro del nodo.
    pub(crate) fn atr_leer_en_nodo(&mut self, ino: &Inodo) -> R<Vec<Atributo>> {
        let (ini, fin) = match self.atr_area_nodo(ino) {
            Some(x) => x,
            None => return Ok(Vec::new()),
        };
        if l32(&ino.b, ini) != MAGIA_ATRIBUTOS {
            return Ok(Vec::new());
        }
        let region = ino.b[ini + 4..fin].to_vec();
        self.atr_interpretar(&region, 0, ino.num as u64)
    }

    fn atr_leer_bloque_crudo(&mut self, bloque: u64) -> R<Vec<u8>> {
        self.validar_rango(bloque, 1, "bloque de atributos fuera del volumen o sobre el sistema")?;
        let d = self.meta(bloque)?;
        if l32(&d, 0) != MAGIA_ATRIBUTOS {
            return Err(self.dano("firma del bloque de atributos", bloque, MAGIA_ATRIBUTOS as u64, l32(&d, 0) as u64));
        }
        if l32(&d, 8) != 1 {
            return Err(self.dano("bloques de un bloque de atributos", bloque, 1, l32(&d, 8) as u64));
        }
        if self.r.csum {
            let mut copia = d.clone();
            e32(&mut copia, 16, 0);
            let mut c = crc32c(self.semilla, &bloque.to_le_bytes());
            c = crc32c(c, &copia);
            if c != l32(&d, 16) {
                return Err(self.dano("suma del bloque de atributos", bloque, c as u64, l32(&d, 16) as u64));
            }
        }
        Ok(d)
    }

    /// Los atributos del bloque que señala el nodo.
    pub(crate) fn atr_leer_en_bloque(&mut self, ino: &Inodo) -> R<Vec<Atributo>> {
        let b = ino.acl(self.r.es64);
        if b == 0 {
            return Ok(Vec::new());
        }
        let d = self.atr_leer_bloque_crudo(b)?;
        self.atr_interpretar(&d[CABECERA_BLOQUE..], -(CABECERA_BLOQUE as isize), b)
    }

    /// Todos los atributos de un nodo: primero los del nodo, luego los del bloque.
    pub(crate) fn atr_leer_todos(&mut self, ino: &Inodo) -> R<Vec<Atributo>> {
        let mut v = self.atr_leer_en_nodo(ino)?;
        v.extend(self.atr_leer_en_bloque(ino)?);
        Ok(v)
    }

    // -----------------------------------------------------------------------
    // Escritura
    // -----------------------------------------------------------------------

    /// Arma una región de entradas con sus valores al final. `hash` pone el
    /// hash de cada entrada (el bloque lo lleva, el nodo no). Devuelve `None`
    /// si no cabe en `tam` bytes.
    fn atr_armar(entradas: &[&Atributo], tam: usize, base_valores: usize, hash: bool) -> Option<Vec<u8>> {
        let mut necesario = 4;
        for a in entradas {
            necesario += largo_entrada_attr(a.nombre.len());
            if a.nodo_valor == 0 {
                necesario += largo_valor(a.valor.len());
            }
        }
        if necesario > tam {
            return None;
        }
        let mut r = vec![0u8; tam];
        let mut p = 0usize;
        let mut fin_valores = tam;
        for a in entradas {
            r[p] = a.nombre.len() as u8;
            r[p + 1] = a.indice;
            if a.nodo_valor != 0 {
                e32(&mut r, p + 4, a.nodo_valor);
                e32(&mut r, p + 8, a.valor.len() as u32);
            } else if !a.valor.is_empty() {
                let l = largo_valor(a.valor.len());
                fin_valores -= l;
                e16(&mut r, p + 2, (fin_valores + base_valores) as u16);
                e32(&mut r, p + 8, a.valor.len() as u32);
                r[fin_valores..fin_valores + a.valor.len()].copy_from_slice(&a.valor);
            }
            if hash {
                e32(&mut r, p + 12, hash_entrada(&a.nombre, &a.valor));
            }
            r[p + CABECERA_ENTRADA..p + CABECERA_ENTRADA + a.nombre.len()].copy_from_slice(&a.nombre);
            p += largo_entrada_attr(a.nombre.len());
        }
        Some(r)
    }

    fn atr_bloque_completo(&self, bloque: u64, referencias: u32, entradas: &[&Atributo]) -> Option<Vec<u8>> {
        let region = Self::atr_armar(entradas, self.tb - CABECERA_BLOQUE, CABECERA_BLOQUE, true)?;
        let mut d = vec![0u8; self.tb];
        d[CABECERA_BLOQUE..].copy_from_slice(&region);
        e32(&mut d, 0, MAGIA_ATRIBUTOS);
        e32(&mut d, 4, referencias);
        e32(&mut d, 8, 1);
        // Hash del bloque: se combinan los hashes de las entradas.
        let mut h: u32 = 0;
        for a in entradas {
            let he = hash_entrada(&a.nombre, &a.valor);
            if he == 0 {
                h = 0;
                break;
            }
            h = (h << 16) ^ (h >> 16) ^ he;
        }
        e32(&mut d, 12, h);
        if self.r.csum {
            let mut c = crc32c(self.semilla, &bloque.to_le_bytes());
            c = crc32c(c, &d);
            e32(&mut d, 16, c);
        }
        Some(d)
    }

    /// Suelta la referencia del nodo al bloque de atributos que tiene.
    fn atr_soltar_bloque(&mut self, ino: &mut Inodo) -> R<()> {
        let b = ino.acl(self.r.es64);
        if b == 0 {
            return Ok(());
        }
        let d = self.atr_leer_bloque_crudo(b)?;
        let refs = l32(&d, 4);
        if refs <= 1 {
            self.liberar_bloques(b, 1, true)?;
        } else {
            let mut nuevo = d.clone();
            e32(&mut nuevo, 4, refs - 1);
            if self.r.csum {
                e32(&mut nuevo, 16, 0);
                let mut c = crc32c(self.semilla, &b.to_le_bytes());
                c = crc32c(c, &nuevo);
                e32(&mut nuevo, 16, c);
            }
            self.poner_meta(b, nuevo);
        }
        self.ajustar_bloques(ino, -1);
        ino.poner_acl(0);
        Ok(())
    }

    /// Reescribe todos los atributos de un nodo (en el nodo lo que quepa, el
    /// resto en un bloque).
    pub(crate) fn atr_guardar(&mut self, ino: &mut Inodo, lista: &[Atributo]) -> R<()> {
        // Reparto: en el nodo lo que cabe, en el bloque el resto.
        let area = self.atr_area_nodo(ino);
        let mut en_nodo: Vec<&Atributo> = Vec::new();
        let mut en_bloque: Vec<&Atributo> = Vec::new();
        let mut usado = 4usize;
        let cabida = match area {
            Some((ini, fin)) => fin - ini - 4,
            None => 0,
        };
        // El atributo de datos en línea va primero: tiene que quedar en el nodo.
        let en_linea = ino.tiene_bandera(FLAG_DATOS_EN_LINEA);
        let es_datos = |a: &Atributo| a.indice == 7 && a.nombre == b"data";
        let mut ordenada: Vec<&Atributo> = Vec::with_capacity(lista.len());
        if en_linea {
            ordenada.extend(lista.iter().filter(|a| es_datos(a)));
        }
        ordenada.extend(lista.iter().filter(|a| !(en_linea && es_datos(a))));
        for a in ordenada {
            let costo = largo_entrada_attr(a.nombre.len()) + if a.nodo_valor == 0 { largo_valor(a.valor.len()) } else { 0 };
            if area.is_some() && en_bloque.is_empty() && usado + costo <= cabida {
                usado += costo;
                en_nodo.push(a);
            } else {
                en_bloque.push(a);
            }
        }
        if en_linea && lista.iter().any(|a| es_datos(a)) && !en_nodo.iter().any(|a| es_datos(a)) {
            return Err(ErrorArchivos::SinEspacio);
        }
        // El nodo.
        if let Some((ini, fin)) = area {
            for x in &mut ino.b[ini..fin] {
                *x = 0;
            }
            if !en_nodo.is_empty() {
                let region = match Self::atr_armar(&en_nodo, fin - ini - 4, 0, false) {
                    Some(r) => r,
                    None => return Err(ErrorArchivos::SinEspacio),
                };
                e32(&mut ino.b, ini, MAGIA_ATRIBUTOS);
                ino.b[ini + 4..fin].copy_from_slice(&region);
            }
        }
        // El bloque.
        if en_bloque.is_empty() {
            return self.atr_soltar_bloque(ino);
        }
        // Ordenados como los deja el formato: por índice, largo y nombre.
        en_bloque.sort_by(|a, b| (a.indice, a.nombre.len(), &a.nombre).cmp(&(b.indice, b.nombre.len(), &b.nombre)));
        let actual = ino.acl(self.r.es64);
        let mut refs_actual = 0;
        if actual != 0 {
            let d = self.atr_leer_bloque_crudo(actual)?;
            refs_actual = l32(&d, 4);
        }
        if actual != 0 && refs_actual == 1 {
            let d = match self.atr_bloque_completo(actual, 1, &en_bloque) {
                Some(d) => d,
                None => return Err(ErrorArchivos::SinEspacio),
            };
            self.poner_meta(actual, d);
            return Ok(());
        }
        // Bloque nuevo (el actual está compartido o no hay).
        let meta = if actual != 0 { actual } else { self.primer_bloque_grupo((ino.num - 1) / self.g.ipg) };
        let (nuevo, _) = self.asignar_bloques(meta, 1)?;
        let d = match self.atr_bloque_completo(nuevo, 1, &en_bloque) {
            Some(d) => d,
            None => {
                self.liberar_bloques(nuevo, 1, false)?;
                return Err(ErrorArchivos::SinEspacio);
            }
        };
        self.poner_meta(nuevo, d);
        self.ajustar_bloques(ino, 1);
        if actual != 0 {
            // Se suelta la referencia al compartido.
            let dc = self.atr_leer_bloque_crudo(actual)?;
            let mut copia = dc;
            e32(&mut copia, 4, refs_actual - 1);
            if self.r.csum {
                e32(&mut copia, 16, 0);
                let mut c = crc32c(self.semilla, &actual.to_le_bytes());
                c = crc32c(c, &copia);
                e32(&mut copia, 16, c);
            }
            self.poner_meta(actual, copia);
            self.ajustar_bloques(ino, -1);
        }
        ino.poner_acl(nuevo);
        Ok(())
    }

    /// Libera el bloque de atributos de un nodo que se borra.
    pub(crate) fn atr_liberar_de_nodo(&mut self, ino: &mut Inodo) -> R<()> {
        self.atr_soltar_bloque(ino)
    }

    // -----------------------------------------------------------------------
    // Interfaz pública del formato (fuera del rasgo general)
    // -----------------------------------------------------------------------

    /// Los nombres completos de los atributos extendidos de un nodo.
    pub fn listar_atributos_extendidos(&mut self, nodo: u32) -> R<Vec<Vec<u8>>> {
        let ino = self.nodo_vivo(nodo)?;
        let todos = self.atr_leer_todos(&ino)?;
        Ok(todos
            .iter()
            .filter(|a| !(a.indice == 7 && a.nombre == b"data"))
            .map(|a| a.nombre_completo())
            .collect())
    }

    /// El valor de un atributo extendido, si existe.
    pub fn leer_atributo_extendido(&mut self, nodo: u32, nombre: &[u8]) -> R<Option<Vec<u8>>> {
        let ino = self.nodo_vivo(nodo)?;
        let (indice, resto) = match separar_nombre(nombre) {
            Some(x) => x,
            None => return Err(ErrorArchivos::ArgumentoInvalido),
        };
        let todos = self.atr_leer_todos(&ino)?;
        Ok(todos.into_iter().find(|a| a.indice == indice && a.nombre == resto).map(|a| a.valor))
    }

    /// Crea o reemplaza un atributo extendido.
    pub fn poner_atributo_extendido(&mut self, nodo: u32, nombre: &[u8], valor: &[u8]) -> R<()> {
        let (indice, resto) = match separar_nombre(nombre) {
            Some((i, r)) => (i, r.to_vec()),
            None => return Err(ErrorArchivos::ArgumentoInvalido),
        };
        if resto.len() > 255 || valor.len() > self.tb - 64 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if indice == 7 && resto == b"data" {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let valor = valor.to_vec();
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(nodo)?;
            let mut todos = s.atr_leer_todos(&ino)?;
            todos.retain(|a| !(a.indice == indice && a.nombre == resto));
            todos.push(Atributo { indice, nombre: resto, valor, nodo_valor: 0 });
            s.atr_guardar(&mut ino, &todos)?;
            let ahora = s.tiempo_ahora();
            ino.poner_cambio(ahora);
            s.escribir_inodo(&ino)
        })
    }

    /// Quita un atributo extendido; `NoExiste` si no estaba.
    pub fn quitar_atributo_extendido(&mut self, nodo: u32, nombre: &[u8]) -> R<()> {
        let (indice, resto) = match separar_nombre(nombre) {
            Some((i, r)) => (i, r.to_vec()),
            None => return Err(ErrorArchivos::ArgumentoInvalido),
        };
        self.atomico(|s| {
            let mut ino = s.nodo_vivo(nodo)?;
            let mut todos = s.atr_leer_todos(&ino)?;
            let antes = todos.len();
            todos.retain(|a| !(a.indice == indice && a.nombre == resto));
            if todos.len() == antes {
                return Err(ErrorArchivos::NoExiste);
            }
            s.atr_guardar(&mut ino, &todos)?;
            let ahora = s.tiempo_ahora();
            ino.poner_cambio(ahora);
            s.escribir_inodo(&ino)
        })
    }
}
