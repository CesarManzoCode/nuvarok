//! Revisión de un volumen montado: una comprobación de consistencia parecida a
//! `chkdsk` en solo lectura. No repara nada; dice todo lo que encuentra.
//!
//! Revisa que cada registro de la MFT en uso esté marcado en su mapa de bits y
//! al revés, que cada clúster lo reclame a lo sumo un atributo y esté marcado
//! en `$Bitmap`, que los registros de extensión pertenezcan a quien los lista,
//! que cada índice esté en orden y que cada nombre de archivo esté en el índice
//! de su directorio y cada entrada de índice apunte a un archivo con ese nombre.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use comun::bloques::AparatoBloques;

use crate::bytes::*;
use crate::ejecuciones;
use crate::fichero::*;
use crate::formato::*;
use crate::indice::*;
use crate::registro::*;
use crate::volumen::{R, Volumen};

/// Cuántos problemas se cuentan con su texto; los demás solo se suman.
const MAX_PROBLEMAS: usize = 100;

/// Lo que encontró la revisión.
#[derive(Clone, Debug, Default)]
pub struct Revision {
    pub registros_en_uso: u64,
    pub directorios: u64,
    pub archivos: u64,
    pub entradas_de_indice: u64,
    pub clusteres_en_uso: u64,
    /// Clústeres marcados como usados que nadie reclama.
    pub clusteres_perdidos: u64,
    /// Los problemas, cada uno con qué estructura, en qué lugar, qué se
    /// esperaba y qué había.
    pub problemas: Vec<String>,
    /// Cuántos problemas hubo en total (puede pasar de los textos guardados).
    pub total_problemas: u64,
}

impl Revision {
    pub fn es_correcta(&self) -> bool {
        self.total_problemas == 0
    }

    fn anotar(&mut self, texto: String) {
        self.total_problemas += 1;
        if self.problemas.len() < MAX_PROBLEMAS {
            self.problemas.push(texto);
        }
    }
}

struct Reclamos {
    bits: Vec<u8>,
    total: u64,
}

impl Reclamos {
    fn nuevo(total: u64) -> Reclamos {
        Reclamos { bits: vec![0u8; ((total + 7) / 8) as usize], total }
    }

    fn reclamar(&mut self, runs: &[ejecuciones::Ejecucion], dueno: &str, numero: u64, rev: &mut Revision) {
        for r in runs {
            let lcn = match r.lcn {
                Some(l) => l,
                None => continue,
            };
            if lcn.checked_add(r.largo).map(|f| f > self.total).unwrap_or(true) {
                rev.anotar(format!("{} {}: una ejecución sale del volumen (clúster {} más {}, hay {})", dueno, numero, lcn, r.largo, self.total));
                continue;
            }
            for c in lcn..lcn + r.largo {
                let (i, m) = ((c / 8) as usize, 1u8 << (c % 8));
                if self.bits[i] & m != 0 {
                    rev.anotar(format!("{} {}: el clúster {} ya lo reclama otro atributo", dueno, numero, c));
                } else {
                    self.bits[i] |= m;
                    rev.clusteres_en_uso += 1;
                }
            }
        }
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Revisa todo el volumen. Solo lee. Falla solo si el aparato falla; lo
    /// dañado se cuenta en la `Revision`.
    pub fn comprobar(&mut self) -> R<Revision> {
        let mut rev = Revision::default();
        let cl = self.g.bytes_cluster as u64;
        let mut reclamos = Reclamos::nuevo(self.g.total_clusteres);
        let f0 = self.cargar(REG_MFT)?;
        let bits_mft = self.leer_atributo_completo(&f0.atributos[f0.buscar_sin_nombre(TIPO_MAPA_BITS).ok_or(comun::archivos::ErrorArchivos::NodoInvalido)?].clone())?;
        let total = self.registros_totales();
        let mut en_uso: Vec<u64> = Vec::new();
        let mut extensiones: Vec<(u64, u64)> = Vec::new();
        let mut listadas: Vec<(u64, u64)> = Vec::new();
        let mut nombres: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut con_indices: Vec<u64> = Vec::new();
        // Registros.
        for n in 0..total {
            let marcado = bits_mft.get((n / 8) as usize).map(|b| b >> (n % 8) & 1 != 0).unwrap_or(false);
            let crudo = match self.leer_registro_crudo(n) {
                Ok(b) => b,
                Err(e) => {
                    if marcado && !(16..24).contains(&n) {
                        let d = self.detalle_dano().map(String::from).unwrap_or_else(|| format!("{}", e));
                        rev.anotar(format!("registro MFT {}: marcado como usado pero no se puede leer ({})", n, d));
                    }
                    continue;
                }
            };
            let usado = l16(&crudo, 0x16) & REG_EN_USO != 0;
            if usado != marcado && !(16..24).contains(&n) {
                rev.anotar(format!("registro MFT {}: el mapa de bits de $MFT dice {} y el registro dice {}", n, marcado as u8, usado as u8));
            }
            if !usado {
                continue;
            }
            rev.registros_en_uso += 1;
            let base = l64(&crudo, 0x20);
            if base != 0 {
                extensiones.push((n, numero_de(base)));
                continue;
            }
            let f = match self.cargar(n) {
                Ok(f) => f,
                Err(e) => {
                    let d = self.detalle_dano().map(String::from).unwrap_or_else(|| format!("{}", e));
                    rev.anotar(format!("registro MFT {}: no se puede cargar ({})", n, d));
                    continue;
                }
            };
            en_uso.push(n);
            if f.banderas & (REG_DIRECTORIO | REG_VISTA) == REG_DIRECTORIO {
                rev.directorios += 1;
            } else if f.banderas & REG_VISTA == 0 {
                rev.archivos += 1;
            }
            for (e, _) in &f.extension {
                listadas.push((*e, n));
            }
            for a in &f.atributos {
                if let Datos::No(x) = &a.datos {
                    reclamos.reclamar(&x.runs, "registro MFT", n, &mut rev);
                    let cubiertos = ejecuciones::clusteres(&x.runs).saturating_mul(cl);
                    if x.runs.first().map(|r| r.vcn).unwrap_or(0) == 0 && x.asignado != cubiertos {
                        rev.anotar(format!(
                            "registro MFT {}: atributo {:#x}: el tamaño asignado ({}) no es el de sus ejecuciones ({})",
                            n, a.tipo, x.asignado, cubiertos
                        ));
                    }
                    if x.real > x.asignado || x.inicializado > x.real {
                        rev.anotar(format!(
                            "registro MFT {}: atributo {:#x}: los tamaños no cumplen inicializado ({}) <= real ({}) <= asignado ({})",
                            n, a.tipo, x.inicializado, x.real, x.asignado
                        ));
                    }
                }
                if a.tipo == TIPO_NOMBRE {
                    if let Some(v) = a.valor() {
                        nombres.push((n, v.clone()));
                    }
                }
            }
            if let Some(l) = &f.lista_no_res {
                reclamos.reclamar(&l.runs, "lista de atributos del registro", n, &mut rev);
            }
            if f.atributos.iter().any(|a| a.tipo == TIPO_RAIZ_INDICE) {
                con_indices.push(n);
            }
            if n >= REG_PRIMER_USUARIO && f.cantidad_nombres() == 0 && !self.huerfanos.contains(&n) {
                rev.anotar(format!("registro MFT {}: está en uso y no tiene ningún nombre", n));
            }
        }
        // Registros de extensión.
        for &(e, base) in &extensiones {
            if !listadas.contains(&(e, base)) {
                rev.anotar(format!("registro de extensión {}: su base {} no lo lista en su $ATTRIBUTE_LIST", e, base));
            }
        }
        for &(e, base) in &listadas {
            if !extensiones.contains(&(e, base)) {
                rev.anotar(format!("registro MFT {}: lista el registro de extensión {} que no está en uso o no le pertenece", base, e));
            }
        }
        // Índices.
        for &n in &con_indices {
            let f = match self.cargar(n) {
                Ok(f) => f,
                Err(_) => continue,
            };
            for i in f.todos(TIPO_RAIZ_INDICE) {
                let nombre = f.atributos[i].nombre.clone();
                self.revisar_indice(&f, &nombre, &mut rev)?;
            }
        }
        // Cada nombre debe estar en el índice de su directorio.
        for (n, valor) in &nombres {
            let nom = match leer_nombre(valor) {
                Some(x) => x,
                None => {
                    rev.anotar(format!("registro MFT {}: un $FILE_NAME no se puede leer", n));
                    continue;
                }
            };
            let padre = nom.padre_numero();
            if *n == REG_RAIZ && padre == REG_RAIZ && nom.nombre == [b'.' as u16] {
                // El nombre de la raíz está en su propio índice como cualquier otro.
            }
            let fp = match self.cargar(padre) {
                Ok(f) => f,
                Err(_) => {
                    rev.anotar(format!("registro MFT {}: su directorio padre {} no existe", n, padre));
                    continue;
                }
            };
            if !fp.es_directorio() {
                rev.anotar(format!("registro MFT {}: su padre {} no es un directorio", n, padre));
                continue;
            }
            match self.indice_buscar_clave(&fp, &NOMBRE_I30, valor) {
                Ok(Some(e)) => {
                    if numero_de(l64(&e, 0)) != *n {
                        rev.anotar(format!("directorio {}: la entrada de «{}» apunta al registro {} y debería apuntar al {}", padre, nombre_texto(&nom.nombre), numero_de(l64(&e, 0)), n));
                    }
                }
                Ok(None) => rev.anotar(format!("directorio {}: falta en su índice la entrada de «{}» del registro {}", padre, nombre_texto(&nom.nombre), n)),
                Err(_) => {
                    let d = self.detalle_dano().map(String::from).unwrap_or_default();
                    rev.anotar(format!("directorio {}: su índice no se puede recorrer ({})", padre, d));
                }
            }
        }
        // `$Bitmap` contra lo reclamado.
        let total_cl = self.g.total_clusteres;
        let mut trozo = vec![0u8; 65536];
        let mut byte = 0u64;
        while byte * 8 < total_cl {
            let n = (((total_cl + 7) / 8) - byte).min(trozo.len() as u64) as usize;
            self.dev.leer_runs(&self.bitmap_runs, cl, byte, &mut trozo[..n])?;
            for (i, &b) in trozo[..n].iter().enumerate() {
                let r = reclamos.bits[(byte as usize) + i];
                if b == r {
                    continue;
                }
                for bit in 0..8u64 {
                    let c = (byte + i as u64) * 8 + bit;
                    if c >= total_cl {
                        break;
                    }
                    let marcado = b >> bit & 1 != 0;
                    let reclamado = r >> bit & 1 != 0;
                    if reclamado && !marcado {
                        rev.anotar(format!("$Bitmap: el clúster {} está en uso por un atributo y figura libre", c));
                    } else if marcado && !reclamado {
                        rev.clusteres_perdidos += 1;
                    }
                }
            }
            byte += n as u64;
        }
        if rev.clusteres_perdidos > 0 {
            let p = rev.clusteres_perdidos;
            rev.anotar(format!("$Bitmap: {} clústeres figuran usados y ningún archivo los reclama", p));
        }
        let _ = en_uso;
        Ok(rev)
    }

    /// Recorre un índice: orden estricto de claves y, en los de nombres, que
    /// cada entrada apunte a un archivo que tiene ese nombre en ese directorio.
    fn revisar_indice(&mut self, f: &Fichero, nombre: &[u16], rev: &mut Revision) -> R<()> {
        let ctx = match self.ctx_indice(f, nombre) {
            Ok(c) => c,
            Err(_) => {
                let d = self.detalle_dano().map(String::from).unwrap_or_default();
                rev.anotar(format!("registro MFT {}: su índice no se puede abrir ({})", f.numero, d));
                return Ok(());
            }
        };
        let mut recorrido = match self.iniciar_recorrido(f, &ctx, None) {
            Ok(r) => r,
            Err(_) => {
                let d = self.detalle_dano().map(String::from).unwrap_or_default();
                rev.anotar(format!("registro MFT {}: su índice no se puede recorrer ({})", f.numero, d));
                return Ok(());
            }
        };
        let es_nombres = ctx.colacion == COLACION_NOMBRE && nombre == NOMBRE_I30;
        let mut anterior: Option<Vec<u8>> = None;
        let mut cuantas = 0u64;
        loop {
            let e = match self.siguiente_entrada(f, &ctx, &mut recorrido) {
                Ok(Some(e)) => e,
                Ok(None) => break,
                Err(_) => {
                    let d = self.detalle_dano().map(String::from).unwrap_or_default();
                    rev.anotar(format!("registro MFT {}: el recorrido de su índice falló ({})", f.numero, d));
                    break;
                }
            };
            cuantas += 1;
            if cuantas > 50_000_000 {
                rev.anotar(format!("registro MFT {}: su índice no termina", f.numero));
                break;
            }
            let klen = l16(&e, 0xA) as usize;
            let clave = match e.get(0x10..0x10 + klen) {
                Some(c) => c.to_vec(),
                None => {
                    rev.anotar(format!("registro MFT {}: una entrada de índice tiene la clave fuera de sí misma", f.numero));
                    continue;
                }
            };
            if let Some(a) = &anterior {
                if comparar_claves(&self.mayus, ctx.colacion, a, &clave, false) != Ordering::Less {
                    rev.anotar(format!("registro MFT {}: el índice {} no está en orden estricto", f.numero, nombre_texto(nombre)));
                }
            }
            if es_nombres {
                rev.entradas_de_indice += 1;
                let objetivo = numero_de(l64(&e, 0));
                match (leer_nombre(&clave), self.cargar(objetivo)) {
                    (Some(n), Ok(fo)) => {
                        let hay = fo.todos(TIPO_NOMBRE).into_iter().any(|i| {
                            fo.atributos[i]
                                .valor()
                                .and_then(|v| leer_nombre(v))
                                .map(|m| m.padre_numero() == f.numero && m.nombre == n.nombre && m.espacio == n.espacio)
                                .unwrap_or(false)
                        });
                        if !hay {
                            rev.anotar(format!("directorio {}: la entrada «{}» apunta al registro {}, que no tiene ese nombre", f.numero, nombre_texto(&n.nombre), objetivo));
                        }
                    }
                    (None, _) => rev.anotar(format!("directorio {}: una entrada de índice no trae un $FILE_NAME válido", f.numero)),
                    (_, Err(_)) => rev.anotar(format!("directorio {}: una entrada apunta al registro {}, que no existe o no está en uso", f.numero, objetivo)),
                }
            }
            anterior = Some(clave);
        }
        Ok(())
    }
}

fn nombre_texto(u: &[u16]) -> String {
    let mut b = Vec::new();
    crate::texto::utf16_a_utf8(u, &mut b);
    String::from_utf8_lossy(&b).into_owned()
}
