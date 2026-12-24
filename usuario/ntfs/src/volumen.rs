//! El volumen NTFS montado: acceso a bytes del aparato, lectura de registros
//! de la MFT, montaje y desmontaje.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{Etiqueta, ErrorArchivos, OpcionesMontaje, Tiempo};
use comun::bloques::{AparatoBloques, ErrorBloques};

use crate::bytes::*;
use crate::ejecuciones::{self, Ejecucion};
use crate::fichero::*;
use crate::diario::EstadoDiario;
use crate::formato::*;
use crate::registro::*;
use crate::texto;

pub type R<T> = Result<T, ErrorArchivos>;

// ---------------------------------------------------------------------------
// Acceso a bytes del aparato
// ---------------------------------------------------------------------------

/// El aparato con acceso por bytes: lee y escribe cualquier rango, completando
/// con lectura y reescritura los bloques que el rango toca a medias.
pub struct Dev<B: AparatoBloques> {
    pub aparato: B,
    pub bloque: usize,
    tmp: Vec<u8>,
    /// Cuando hay una simulación, las escrituras no llegan al aparato: quedan
    /// aquí, por número de bloque, y las lecturas las ven. Sirve para
    /// reproducir el diario `$LogFile` y revisar el resultado antes de decidir
    /// si se confirma en el aparato o se descarta sin haberlo tocado.
    sim: Option<BTreeMap<u64, Vec<u8>>>,
    /// Bytes traídos por adelantado (`adelantar`) y la posición del aparato
    /// desde la que valen; `None` si no valen. Toda escritura los invalida.
    ventana: Vec<u8>,
    ventana_pos: Option<u64>,
}

/// Lo más que se pide al aparato en una sola llamada.
const MAX_LLAMADA: usize = 128 * 1024;
/// Lo que se trae de una vez al leer registros de la MFT y bloques de índice,
/// que vienen seguidos y se piden de a uno.
const VENTANA: usize = 32 * 1024;

impl<B: AparatoBloques> Dev<B> {
    pub fn nuevo(aparato: B) -> Dev<B> {
        let bloque = aparato.tamano_bloque();
        Dev { aparato, bloque, tmp: vec![0u8; bloque], sim: None, ventana: Vec::new(), ventana_pos: None }
    }

    /// Empieza una simulación: de aquí en adelante nada se escribe en el aparato.
    pub fn iniciar_simulacion(&mut self) {
        self.ventana_pos = None;
        self.sim = Some(BTreeMap::new());
    }

    /// Tira lo simulado: el aparato queda como estaba.
    pub fn descartar_simulacion(&mut self) {
        self.ventana_pos = None;
        self.sim = None;
    }

    /// Escribe en el aparato todo lo simulado, de menor a mayor bloque, y
    /// termina la simulación. No vacía el aparato.
    pub fn confirmar_simulacion(&mut self) -> Result<(), ErrorBloques> {
        self.ventana_pos = None;
        if let Some(sim) = self.sim.take() {
            for (blk, datos) in sim.iter() {
                self.aparato.escribir(*blk, datos)?;
            }
        }
        Ok(())
    }

    /// Pone sobre `buf` (que empieza en el bloque `blk`) lo que la simulación
    /// cambió.
    fn parchear(&self, blk: u64, buf: &mut [u8]) {
        if let Some(sim) = &self.sim {
            if sim.is_empty() {
                return;
            }
            let n = (buf.len() / self.bloque) as u64;
            for (b, datos) in sim.range(blk..blk.saturating_add(n)) {
                let i = ((*b - blk) as usize) * self.bloque;
                buf[i..i + self.bloque].copy_from_slice(datos);
            }
        }
    }

    fn escribir_simulado(&mut self, offset: u64, datos: &[u8]) -> Result<(), ErrorBloques> {
        let bs = self.bloque as u64;
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let pos = offset + hecho as u64;
            let blk = pos / bs;
            let dentro = (pos % bs) as usize;
            let n = (datos.len() - hecho).min(self.bloque - dentro);
            let mut actual = vec![0u8; self.bloque];
            self.leer(blk * bs, &mut actual)?;
            actual[dentro..dentro + n].copy_from_slice(&datos[hecho..hecho + n]);
            if let Some(sim) = self.sim.as_mut() {
                sim.insert(blk, actual);
            }
            hecho += n;
        }
        Ok(())
    }

    pub fn bytes_totales(&self) -> u64 {
        self.aparato.cantidad_bloques().saturating_mul(self.bloque as u64)
    }

    /// Trae de una vez el tramo del contenido de `runs` (de `VENTANA` bytes,
    /// alineado) donde está `offset`, para que las lecturas que caigan dentro
    /// no vayan al aparato. Si el tramo no está seguido en el aparato o no se
    /// puede leer entero, no hace nada: la lectura pedida va sola.
    pub fn adelantar(&mut self, runs: &[Ejecucion], cluster: u64, offset: u64) {
        let ini = offset - offset % VENTANA as u64;
        let vcn = ini / cluster;
        let Some(r) = ejecuciones::localizar(runs, vcn).map(|i| runs[i]) else { return };
        let Some(l) = r.lcn else { return };
        if ini.saturating_add(VENTANA as u64) > r.fin_vcn().saturating_mul(cluster) {
            return;
        }
        let Some(dev) = l.saturating_add(vcn - r.vcn).checked_mul(cluster).and_then(|x| x.checked_add(ini % cluster)) else { return };
        if self.ventana_pos == Some(dev) {
            return;
        }
        self.ventana_pos = None;
        let mut ventana = core::mem::take(&mut self.ventana);
        ventana.resize(VENTANA, 0);
        let leida = self.leer(dev, &mut ventana).is_ok();
        self.ventana = ventana;
        self.ventana_pos = leida.then_some(dev);
    }

    pub fn leer(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), ErrorBloques> {
        if let Some(desde) = self.ventana_pos
            && offset >= desde
            && offset.saturating_add(buf.len() as u64) <= desde.saturating_add(self.ventana.len() as u64)
        {
            let o = (offset - desde) as usize;
            buf.copy_from_slice(&self.ventana[o..o + buf.len()]);
            return Ok(());
        }
        let bs = self.bloque as u64;
        let mut hecho = 0usize;
        while hecho < buf.len() {
            let pos = offset + hecho as u64;
            let blk = pos / bs;
            let dentro = (pos % bs) as usize;
            let resto = buf.len() - hecho;
            if dentro == 0 && resto >= self.bloque {
                let n = (resto / self.bloque * self.bloque).min(MAX_LLAMADA / self.bloque * self.bloque).max(self.bloque);
                self.aparato.leer(blk, &mut buf[hecho..hecho + n])?;
                self.parchear(blk, &mut buf[hecho..hecho + n]);
                hecho += n;
            } else {
                self.aparato.leer(blk, &mut self.tmp)?;
                if self.sim.is_some() {
                    let mut t = core::mem::take(&mut self.tmp);
                    self.parchear(blk, &mut t);
                    self.tmp = t;
                }
                let n = resto.min(self.bloque - dentro);
                buf[hecho..hecho + n].copy_from_slice(&self.tmp[dentro..dentro + n]);
                hecho += n;
            }
        }
        Ok(())
    }

    pub fn escribir(&mut self, offset: u64, datos: &[u8]) -> Result<(), ErrorBloques> {
        self.ventana_pos = None;
        if self.sim.is_some() {
            return self.escribir_simulado(offset, datos);
        }
        let bs = self.bloque as u64;
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let pos = offset + hecho as u64;
            let blk = pos / bs;
            let dentro = (pos % bs) as usize;
            let resto = datos.len() - hecho;
            if dentro == 0 && resto >= self.bloque {
                let n = (resto / self.bloque * self.bloque).min(MAX_LLAMADA / self.bloque * self.bloque).max(self.bloque);
                self.aparato.escribir(blk, &datos[hecho..hecho + n])?;
                hecho += n;
            } else {
                self.aparato.leer(blk, &mut self.tmp)?;
                let n = resto.min(self.bloque - dentro);
                self.tmp[dentro..dentro + n].copy_from_slice(&datos[hecho..hecho + n]);
                self.aparato.escribir(blk, &self.tmp)?;
                hecho += n;
            }
        }
        Ok(())
    }

    /// Lee `buf.len()` bytes del contenido que describen `runs` a partir del
    /// byte `offset` del contenido. Los huecos leen ceros.
    pub fn leer_runs(&mut self, runs: &[Ejecucion], cluster: u64, offset: u64, buf: &mut [u8]) -> R<()> {
        let mut hecho = 0usize;
        while hecho < buf.len() {
            let pos = offset + hecho as u64;
            let vcn = pos / cluster;
            let dentro = pos % cluster;
            let i = ejecuciones::localizar(runs, vcn).ok_or(ErrorArchivos::Corrupto {
                texto: "lectura fuera de las ejecuciones del atributo (la lista de ejecuciones no cubre el VCN pedido)",
                numero: vcn,
            })?;
            let r = runs[i];
            let en_run = (r.fin_vcn() - vcn).saturating_mul(cluster) - dentro;
            let n = ((buf.len() - hecho) as u64).min(en_run) as usize;
            match r.lcn {
                None => buf[hecho..hecho + n].fill(0),
                Some(l) => {
                    let dev = (l + (vcn - r.vcn))
                        .checked_mul(cluster)
                        .and_then(|x| x.checked_add(dentro))
                        .ok_or(ErrorArchivos::Corrupto { texto: "el LCN de una ejecución desborda la posición en el aparato", numero: l })?;
                    self.leer(dev, &mut buf[hecho..hecho + n])?;
                }
            }
            hecho += n;
        }
        Ok(())
    }

    /// Escribe `datos` en el contenido que describen `runs`. Escribir en un
    /// hueco es un error del que llama (antes debe asignar los clústeres).
    pub fn escribir_runs(&mut self, runs: &[Ejecucion], cluster: u64, offset: u64, datos: &[u8]) -> R<()> {
        let mut hecho = 0usize;
        while hecho < datos.len() {
            let pos = offset + hecho as u64;
            let vcn = pos / cluster;
            let dentro = pos % cluster;
            let i = ejecuciones::localizar(runs, vcn).ok_or(ErrorArchivos::Corrupto {
                texto: "escritura fuera de las ejecuciones del atributo (la lista de ejecuciones no cubre el VCN pedido)",
                numero: vcn,
            })?;
            let r = runs[i];
            let en_run = (r.fin_vcn() - vcn).saturating_mul(cluster) - dentro;
            let n = ((datos.len() - hecho) as u64).min(en_run) as usize;
            match r.lcn {
                None => {
                    return Err(ErrorArchivos::Corrupto { texto: "se intentó escribir en un hueco sin clústeres asignados", numero: vcn });
                }
                Some(l) => {
                    let dev = (l + (vcn - r.vcn))
                        .checked_mul(cluster)
                        .and_then(|x| x.checked_add(dentro))
                        .ok_or(ErrorArchivos::Corrupto { texto: "el LCN de una ejecución desborda la posición en el aparato", numero: l })?;
                    self.escribir(dev, &datos[hecho..hecho + n])?;
                }
            }
            hecho += n;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Geometría (sector de arranque)
// ---------------------------------------------------------------------------

/// Lo que dice el sector de arranque.
#[derive(Clone, Copy, Debug)]
pub struct Geometria {
    pub bytes_sector: u32,
    pub bytes_cluster: u32,
    pub total_sectores: u64,
    pub total_clusteres: u64,
    pub mft_lcn: u64,
    pub espejo_lcn: u64,
    pub tam_registro: u32,
    pub tam_indice: u32,
    pub serie: u64,
}

fn tam_por_cluster(c: i8, bytes_cluster: u32) -> Option<u32> {
    if c > 0 {
        (c as u32).checked_mul(bytes_cluster)
    } else if c < 0 && c >= -31 {
        1u32.checked_shl((-(c as i32)) as u32)
    } else {
        None
    }
}

impl Geometria {
    /// Lee y valida el sector de arranque (los primeros 512 bytes). `bytes_aparato`
    /// es el tamaño del aparato.
    pub fn leer(s: &[u8], bytes_aparato: u64) -> Result<Geometria, Dano> {
        if s.len() < 512 {
            return Err(dano("sector de arranque: más corto que 512 bytes", 512, s.len() as u64));
        }
        if &s[3..11] != b"NTFS    " {
            return Err(dano("sector de arranque: el identificador del fabricante no es «NTFS    »", u64::from_le_bytes(*b"NTFS    "), l64(s, 3)));
        }
        if s[510] != 0x55 || s[511] != 0xAA {
            return Err(dano("sector de arranque: la firma de los bytes 510 y 511 no es 55 AA", 0xAA55, l16(s, 510) as u64));
        }
        let bps = l16(s, 11) as u32;
        if !matches!(bps, 512 | 1024 | 2048 | 4096) {
            return Err(dano("sector de arranque: bytes por sector distintos de 512, 1024, 2048 y 4096", 512, bps as u64));
        }
        let crudo = s[13];
        let spc: u32 = if crudo == 0 {
            0
        } else if crudo <= 128 {
            crudo as u32
        } else {
            1u32.checked_shl(256 - crudo as u32).unwrap_or(0)
        };
        if spc == 0 || !spc.is_power_of_two() {
            return Err(dano("sector de arranque: sectores por clúster no es una potencia de dos", 8, crudo as u64));
        }
        let bytes_cluster = match bps.checked_mul(spc) {
            Some(c) if c <= 1 << 26 => c,
            _ => return Err(dano("sector de arranque: el clúster pasa de 64 MiB", 1 << 26, bps as u64 * spc as u64)),
        };
        if l16(s, 14) != 0 {
            return Err(dano("sector de arranque: sectores reservados distintos de cero", 0, l16(s, 14) as u64));
        }
        let total_sectores = l64(s, 0x28);
        if total_sectores == 0 || total_sectores > bytes_aparato / bps as u64 {
            return Err(dano("sector de arranque: el volumen declara más sectores de los que tiene el aparato", bytes_aparato / bps as u64, total_sectores));
        }
        let total_clusteres = total_sectores / spc as u64;
        let mft_lcn = l64(s, 0x30);
        let espejo_lcn = l64(s, 0x38);
        if mft_lcn >= total_clusteres {
            return Err(dano("sector de arranque: el LCN de $MFT sale del volumen", total_clusteres, mft_lcn));
        }
        if espejo_lcn >= total_clusteres {
            return Err(dano("sector de arranque: el LCN de $MFTMirr sale del volumen", total_clusteres, espejo_lcn));
        }
        let tam_registro = tam_por_cluster(s[0x40] as i8, bytes_cluster).unwrap_or(0);
        if !tam_registro.is_power_of_two() || !(1024..=65536).contains(&tam_registro) {
            return Err(dano("sector de arranque: tamaño de registro de la MFT distinto de una potencia de dos entre 1024 y 65536", 1024, tam_registro as u64));
        }
        let tam_indice = tam_por_cluster(s[0x44] as i8, bytes_cluster).unwrap_or(0);
        if !tam_indice.is_power_of_two() || !(512..=65536).contains(&tam_indice) {
            return Err(dano("sector de arranque: tamaño de bloque de índice distinto de una potencia de dos entre 512 y 65536", 4096, tam_indice as u64));
        }
        Ok(Geometria {
            bytes_sector: bps,
            bytes_cluster,
            total_sectores,
            total_clusteres,
            mft_lcn,
            espejo_lcn,
            tam_registro,
            tam_indice,
            serie: l64(s, 0x48),
        })
    }
}

// ---------------------------------------------------------------------------
// El volumen
// ---------------------------------------------------------------------------

/// Un cursor de lectura de directorio: dónde seguir después de la última
/// entrada entregada (ver «Posiciones de directorio» de `comun::archivos`).
#[derive(Clone, Debug)]
pub struct Cursor {
    pub id: u64,
    pub directorio: u64,
    pub nombre: Vec<u16>,
}

/// Por qué falló un montaje, con todo el detalle del daño si lo hubo (D-035).
#[derive(Clone, Debug)]
pub struct ErrorMontaje {
    pub error: ErrorArchivos,
    pub detalle: String,
}

/// Un volumen NTFS montado sobre un aparato de bloques.
pub struct Volumen<B: AparatoBloques> {
    pub(crate) dev: Dev<B>,
    pub(crate) g: Geometria,
    pub(crate) solo_lectura: bool,
    pub(crate) motivo: Option<String>,
    pub(crate) opciones: OpcionesMontaje,
    pub(crate) detalle: Option<String>,
    pub(crate) ahora: Tiempo,
    /// Ejecuciones de `$MFT` y su tamaño real.
    pub(crate) mft_runs: Vec<Ejecucion>,
    pub(crate) mft_tam: u64,
    pub(crate) espejo_runs: Vec<Ejecucion>,
    pub(crate) bitmap_runs: Vec<Ejecucion>,
    pub(crate) bitmap_tam: u64,
    pub(crate) mayus: Vec<u16>,
    pub(crate) version: (u8, u8),
    pub(crate) etiqueta: Etiqueta,
    pub(crate) libres: Option<u64>,
    pub(crate) proximo_cluster: u64,
    pub(crate) proximo_registro: u64,
    pub(crate) zona_mft_fin: u64,
    pub(crate) huerfanos: Vec<u64>,
    pub(crate) por_copiar: Vec<u64>,
    pub(crate) cursores: Vec<Cursor>,
    pub(crate) siguiente_cursor: u64,
    pub(crate) reparse: Option<u64>,
    pub(crate) idobjeto: Option<u64>,
    pub(crate) marcado_sucio: bool,
    pub(crate) nombres_cortos: bool,
}

/// Cantidad de cursores de directorio que se recuerdan.
pub(crate) const MAX_CURSORES: usize = 256;

impl<B: AparatoBloques> Volumen<B> {
    // ---- Errores ---------------------------------------------------------

    /// Registra el detalle completo de un daño y devuelve el error de la
    /// interfaz con la estructura y el número del lugar.
    pub(crate) fn corrupto(&mut self, d: Dano, estructura: &str, numero: u64) -> ErrorArchivos {
        self.detalle = Some(format!(
            "{} {}: {}; se esperaba {:#x} y se encontró {:#x}",
            estructura, numero, d.texto, d.esperaba, d.encontro
        ));
        ErrorArchivos::Corrupto { texto: d.texto, numero }
    }

    /// Un daño propio del volumen, sin pasar por una lectura.
    pub(crate) fn dano_propio(&mut self, texto: &'static str, numero: u64, esperaba: u64, encontro: u64) -> ErrorArchivos {
        self.corrupto(dano(texto, esperaba, encontro), "volumen", numero)
    }

    pub(crate) fn exigir_escritura(&self) -> R<()> {
        if self.solo_lectura { Err(ErrorArchivos::SoloLectura) } else { Ok(()) }
    }

    // ---- Datos del volumen ----------------------------------------------

    pub fn geometria(&self) -> &Geometria {
        &self.g
    }

    /// Por qué el volumen quedó montado de solo lectura sin que se pidiera, si
    /// es el caso.
    pub fn motivo_solo_lectura(&self) -> Option<&str> {
        self.motivo.as_deref()
    }

    /// El detalle completo del último daño encontrado (qué estructura, en qué
    /// lugar, qué se esperaba y qué había).
    pub fn detalle_dano(&self) -> Option<&str> {
        self.detalle.as_deref()
    }

    /// Versión de NTFS del volumen (mayor, menor).
    pub fn version(&self) -> (u8, u8) {
        self.version
    }

    pub fn etiqueta(&self) -> &Etiqueta {
        &self.etiqueta
    }

    pub fn numero_serie(&self) -> u64 {
        self.g.serie
    }

    /// Cuántos nodos huérfanos (sin nombre, aún abiertos) conserva.
    pub fn cantidad_huerfanos(&self) -> usize {
        self.huerfanos.len()
    }

    pub fn aparato(&self) -> &B {
        &self.dev.aparato
    }

    // ---- Registros de la MFT --------------------------------------------

    /// Cuántos registros caben en `$MFT`.
    pub fn registros_totales(&self) -> u64 {
        self.mft_tam / self.g.tam_registro as u64
    }

    /// Lee el registro `n` crudo (con los fixups ya quitados).
    pub(crate) fn leer_registro_crudo(&mut self, n: u64) -> R<Vec<u8>> {
        let rec = self.g.tam_registro as u64;
        let off = n.checked_mul(rec).ok_or(ErrorArchivos::NodoInvalido)?;
        if off + rec > self.mft_tam {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let mut buf = vec![0u8; rec as usize];
        let cl = self.g.bytes_cluster as u64;
        self.dev.adelantar(&self.mft_runs, cl, off);
        self.dev.leer_runs(&self.mft_runs, cl, off, &mut buf)?;
        if &buf[0..4] != b"FILE" {
            if buf.iter().all(|&b| b == 0) {
                return Err(ErrorArchivos::NodoInvalido);
            }
            let d = dano("registro MFT: la firma no es «FILE»", u32::from_le_bytes(*b"FILE") as u64, l32(&buf, 0) as u64);
            return Err(self.corrupto(d, "registro MFT", n));
        }
        let desp = l16(&buf, 4) as usize;
        let cant = l16(&buf, 6) as usize;
        if let Err(d) = quitar_fixups(&mut buf, desp, cant) {
            return Err(self.corrupto(d, "registro MFT", n));
        }
        Ok(buf)
    }

    /// Escribe el registro `n` (ya armado, con sus fixups) y, si es de los
    /// primeros cuatro, también en `$MFTMirr`.
    pub(crate) fn escribir_registro_crudo(&mut self, n: u64, buf: &[u8]) -> R<()> {
        self.exigir_escritura()?;
        let rec = self.g.tam_registro as u64;
        let off = n * rec;
        let cl = self.g.bytes_cluster as u64;
        self.dev.escribir_runs(&self.mft_runs, cl, off, buf)?;
        if n < 4 && !self.espejo_runs.is_empty() && (n + 1) * rec <= ejecuciones::clusteres(&self.espejo_runs) * cl {
            self.dev.escribir_runs(&self.espejo_runs, cl, off, buf)?;
        }
        Ok(())
    }

    /// Carga un archivo: su registro base y, si tiene lista de atributos, los
    /// registros de extensión, con los atributos fragmentados ya juntos.
    pub(crate) fn cargar(&mut self, numero: u64) -> R<Fichero> {
        let buf = self.leer_registro_crudo(numero)?;
        let (cab, piezas) = match analizar(&buf) {
            Ok(x) => x,
            Err(d) => return Err(self.corrupto(d, "registro MFT", numero)),
        };
        if cab.banderas & REG_EN_USO == 0 || cab.base != 0 {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let mut f = Fichero::nuevo(numero, cab.secuencia, cab.banderas);
        f.lsn = cab.lsn;
        f.siguiente_id = cab.siguiente_id;
        let mut todas: Vec<Pieza> = Vec::new();
        let mut lista: Option<Atributo> = None;
        for p in piezas {
            if p.atributo.tipo == TIPO_LISTA {
                lista = Some(p.atributo);
            } else {
                todas.push(p);
            }
        }
        if let Some(l) = lista {
            let bytes = self.leer_atributo_completo(&l)?;
            let entradas = match analizar_lista(&bytes) {
                Ok(e) => e,
                Err(d) => return Err(self.corrupto(d, "lista de atributos del registro", numero)),
            };
            let mut vistos: Vec<u64> = Vec::new();
            for e in &entradas {
                let n = numero_de(e.registro);
                if n != numero && !vistos.contains(&n) {
                    vistos.push(n);
                }
            }
            for n in vistos {
                let eb = self.leer_registro_crudo(n)?;
                let (ecab, epiezas) = match analizar(&eb) {
                    Ok(x) => x,
                    Err(d) => return Err(self.corrupto(d, "registro de extensión", n)),
                };
                if numero_de(ecab.base) != numero || ecab.banderas & REG_EN_USO == 0 {
                    let d = dano("registro de extensión: su registro base no es el que lo lista", numero, numero_de(ecab.base));
                    return Err(self.corrupto(d, "registro de extensión", n));
                }
                f.extension.push((n, ecab.secuencia));
                for p in epiezas {
                    if p.atributo.tipo != TIPO_LISTA {
                        todas.push(p);
                    }
                }
            }
            if let Datos::No(n) = &l.datos {
                f.lista_no_res = Some(n.clone());
            }
        }
        // Junta los trozos de los no residentes con el mismo tipo y nombre.
        let mut res: Vec<Atributo> = Vec::new();
        let mut no_res: Vec<Pieza> = Vec::new();
        for p in todas {
            if p.atributo.es_residente() {
                res.push(p.atributo);
            } else {
                no_res.push(p);
            }
        }
        no_res.sort_by(|a, b| (a.atributo.tipo, &a.atributo.nombre, a.vcn_ini).cmp(&(b.atributo.tipo, &b.atributo.nombre, b.vcn_ini)));
        let mut juntos: Vec<Atributo> = Vec::new();
        for p in no_res {
            let mismo = match juntos.last() {
                Some(u) => u.tipo == p.atributo.tipo && u.nombre == p.atributo.nombre,
                None => false,
            };
            if mismo {
                let u = juntos.last_mut().unwrap();
                let nu = u.no_res_mut().unwrap();
                if let Datos::No(np) = p.atributo.datos {
                    if p.vcn_ini != ejecuciones::clusteres(&nu.runs) + nu.runs.first().map(|r| r.vcn).unwrap_or(0) {
                        let d = dano("atributo no residente: los trozos de su lista de ejecuciones no son contiguos", ejecuciones::clusteres(&nu.runs), p.vcn_ini);
                        return Err(self.corrupto(d, "registro MFT", numero));
                    }
                    nu.runs.extend(np.runs);
                }
            } else {
                juntos.push(p.atributo);
            }
        }
        res.extend(juntos);
        f.atributos = res;
        // Orden estable por tipo y nombre (los trozos de extensión llegaron revueltos).
        f.atributos.sort_by(|a, b| a.tipo.cmp(&b.tipo));
        Ok(f)
    }

    /// Lee un atributo entero a memoria.
    pub(crate) fn leer_atributo_completo(&mut self, a: &Atributo) -> R<Vec<u8>> {
        match &a.datos {
            Datos::Res(v) => Ok(v.clone()),
            Datos::No(n) => {
                if n.real > 1 << 30 {
                    return Err(self.dano_propio("atributo demasiado grande para leerlo entero", a.tipo as u64, 1 << 30, n.real));
                }
                let mut v = vec![0u8; n.real as usize];
                let leidos = self.leer_atributo(a, 0, &mut v)?;
                v.truncate(leidos);
                Ok(v)
            }
        }
    }

    // ---- Montaje ---------------------------------------------------------

    /// Monta y, si falla, dice todo el detalle del daño.
    pub fn montar_detallado(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, ErrorMontaje> {
        let mut dev = Dev::nuevo(aparato);
        let mut sector = vec![0u8; 512];
        let total = dev.bytes_totales();
        if let Err(e) = dev.leer(0, &mut sector) {
            return Err(ErrorMontaje { error: e.into(), detalle: format!("no se pudo leer el sector de arranque: {:?}", e) });
        }
        let g = match Geometria::leer(&sector, total) {
            Ok(g) => g,
            Err(d) => {
                return Err(ErrorMontaje {
                    error: ErrorArchivos::Corrupto { texto: d.texto, numero: 0 },
                    detalle: format!(
                        "sector de arranque (bloque 0): {}; se esperaba {:#x} y se encontró {:#x}",
                        d.texto, d.esperaba, d.encontro
                    ),
                });
            }
        };
        let solo_lectura = opciones.solo_lectura || dev.aparato.solo_lectura();
        let mut v = Volumen {
            dev,
            g,
            solo_lectura,
            motivo: if !opciones.solo_lectura && solo_lectura { Some(String::from("el aparato de bloques es de solo lectura")) } else { None },
            opciones,
            detalle: None,
            ahora: Tiempo::ORIGEN,
            mft_runs: Vec::new(),
            mft_tam: 0,
            espejo_runs: Vec::new(),
            bitmap_runs: Vec::new(),
            bitmap_tam: 0,
            mayus: Vec::new(),
            version: (0, 0),
            etiqueta: Etiqueta::VACIA,
            libres: None,
            proximo_cluster: 0,
            proximo_registro: REG_PRIMER_USUARIO,
            zona_mft_fin: 0,
            huerfanos: Vec::new(),
            por_copiar: Vec::new(),
            cursores: Vec::new(),
            siguiente_cursor: 3,
            reparse: None,
            idobjeto: None,
            marcado_sucio: false,
            nombres_cortos: false,
        };
        match v.preparar() {
            Ok(()) => Ok(v),
            Err(e) => {
                let detalle = match v.detalle.take() {
                    Some(d) => d,
                    None => format!("{}", e),
                };
                Err(ErrorMontaje { error: e, detalle })
            }
        }
    }

    /// Lo que sigue al sector de arranque: carga las estructuras, decide si se
    /// puede escribir (reproduciendo el diario si hace falta) y marca el
    /// volumen sucio mientras esté montado con escritura.
    fn preparar(&mut self) -> R<()> {
        let banderas = self.cargar_estructuras()?;
        let quiere_escribir = !self.solo_lectura;
        // 1. Operaciones pendientes de Windows y bandera de reanálisis.
        if quiere_escribir {
            if banderas & !(VOL_SUCIO | VOL_MODIFICADO_POR_CHKDSK) != 0 {
                let _ = (VOL_REDIMENSIONAR_LOG, VOL_ACTUALIZAR_AL_MONTAR, VOL_MONTADO_EN_NT4, VOL_DIARIO_USN_BORRANDO, VOL_REPARAR_IDS);
                self.forzar_solo_lectura(String::from(
                    "el volumen tiene pendiente una operación de Windows (redimensionar el diario, actualizar al montar o reparar identificadores)",
                ));
            } else if self.revisar_hibernacion()? {
                self.forzar_solo_lectura(String::from(
                    "Windows dejó el volumen hibernado (inicio rápido o hibernación: hiberfil.sys tiene una imagen); hay que apagarlo del todo desde Windows",
                ));
            }
        }
        // 2. El diario.
        let mut reproducido = false;
        {
            match self.estado_diario()? {
                EstadoDiario::Vacio | EstadoDiario::Limpio => {}
                EstadoDiario::Invalido(texto) => {
                    if !self.solo_lectura {
                        self.forzar_solo_lectura(format!("el diario $LogFile no se puede leer: {}", texto));
                    }
                }
                EstadoDiario::Sucio(r) => {
                    self.dev.iniciar_simulacion();
                    match self.reproducir_diario(&r) {
                        Ok(_) => match self.cargar_estructuras() {
                            Ok(_) => reproducido = true,
                            Err(e) => {
                                self.dev.descartar_simulacion();
                                self.cargar_estructuras()?;
                                let t = format!("después de reproducir el diario el volumen no se puede leer: {}", e);
                                self.detalle = Some(t.clone());
                                if !self.solo_lectura {
                                    self.forzar_solo_lectura(t);
                                }
                            }
                        },
                        Err(texto) => {
                            self.dev.descartar_simulacion();
                            self.cargar_estructuras()?;
                            let t = format!("el diario $LogFile tiene operaciones sin confirmar y no se pudo reproducir: {}", texto);
                            self.detalle = Some(t.clone());
                            if !self.solo_lectura {
                                self.forzar_solo_lectura(t);
                            }
                        }
                    }
                }
            }
        }
        // 3. Un volumen que quedó sucio, o que se acaba de reparar con el
        // diario, se revisa antes de escribirle.
        if !self.solo_lectura && (banderas & VOL_SUCIO != 0 || reproducido) {
            let revision = self.comprobar()?;
            if !revision.es_correcta() {
                let primero = revision.problemas.first().cloned().unwrap_or_default();
                let t = format!(
                    "el volumen quedó sucio ({}) y la revisión encontró {} problemas, el primero: {}",
                    if reproducido { "se reprodujo su diario" } else { "se apagó sin desmontar" },
                    revision.total_problemas,
                    primero
                );
                self.detalle = Some(t.clone());
                if reproducido {
                    self.dev.descartar_simulacion();
                    self.cargar_estructuras()?;
                    reproducido = false;
                }
                self.forzar_solo_lectura(t);
            }
        }
        // 4. Confirmación en el aparato: primero lo reproducido, después el
        // diario vacío (si se corta en medio, el siguiente montaje lo rehace).
        if reproducido && !self.solo_lectura {
            self.dev.confirmar_simulacion()?;
            self.vaciar_aparato()?;
            self.vaciar_diario()?;
            self.vaciar_aparato()?;
        }
        if !self.solo_lectura {
            self.marcar_sucio(true)?;
            self.marcado_sucio = true;
            self.vaciar_aparato()?;
        }
        Ok(())
    }

    fn forzar_solo_lectura(&mut self, motivo: String) {
        if self.motivo.is_none() && !self.opciones.solo_lectura {
            self.motivo = Some(motivo);
        }
        self.solo_lectura = true;
    }

    /// Lee lo que hace falta para trabajar con el volumen: `$MFT`, `$MFTMirr`,
    /// `$Volume`, `$UpCase`, `$Bitmap` y `$Extend`. Devuelve las banderas de
    /// `$Volume`. Se puede repetir (después de reproducir el diario).
    fn cargar_estructuras(&mut self) -> R<u16> {
        let rec = self.g.tam_registro as usize;
        let cl = self.g.bytes_cluster as u64;
        // Registro 0: lo único conocido de `$MFT` es dónde empieza su primer trozo.
        let mut buf = vec![0u8; rec];
        self.dev.leer(self.g.mft_lcn * cl, &mut buf)?;
        if &buf[0..4] != b"FILE" {
            let d = dano("registro de $MFT: la firma no es «FILE»", u32::from_le_bytes(*b"FILE") as u64, l32(&buf, 0) as u64);
            return Err(self.corrupto(d, "registro MFT", 0));
        }
        let desp = l16(&buf, 4) as usize;
        let cant = l16(&buf, 6) as usize;
        if let Err(d) = quitar_fixups(&mut buf, desp, cant) {
            return Err(self.corrupto(d, "registro MFT", 0));
        }
        let (_, piezas) = match analizar(&buf) {
            Ok(x) => x,
            Err(d) => return Err(self.corrupto(d, "registro MFT", 0)),
        };
        let mut primero: Option<(Vec<Ejecucion>, u64)> = None;
        for p in &piezas {
            if p.atributo.tipo == TIPO_DATOS && p.atributo.nombre.is_empty() && p.vcn_ini == 0 {
                if let Datos::No(n) = &p.atributo.datos {
                    primero = Some((n.runs.clone(), n.real));
                }
            }
        }
        let (runs0, real0) = match primero {
            Some(x) => x,
            None => {
                let d = dano("registro de $MFT: no tiene $DATA no residente", 1, 0);
                return Err(self.corrupto(d, "registro MFT", 0));
            }
        };
        self.mft_runs = runs0;
        self.mft_tam = real0;
        // Ahora con el modelo completo (por si `$MFT` tiene lista de atributos).
        let f0 = self.cargar(REG_MFT)?;
        match f0.datos_sin_nombre().and_then(|i| f0.atributos[i].no_res()) {
            Some(n) => {
                self.mft_runs = n.runs.clone();
                self.mft_tam = n.real;
            }
            None => {
                let d = dano("registro de $MFT: no tiene $DATA no residente", 1, 0);
                return Err(self.corrupto(d, "registro MFT", 0));
            }
        }
        if self.mft_tam < self.g.tam_registro as u64 * 16 {
            let d = dano("$MFT: es más chica que los 16 registros de sistema", 16 * self.g.tam_registro as u64, self.mft_tam);
            return Err(self.corrupto(d, "registro MFT", 0));
        }
        // $MFTMirr.
        let f1 = self.cargar(REG_ESPEJO)?;
        if let Some(n) = f1.datos_sin_nombre().and_then(|i| f1.atributos[i].no_res()) {
            self.espejo_runs = n.runs.clone();
        }
        // $Volume.
        let f3 = self.cargar(REG_VOLUMEN)?;
        let info = match f3.buscar_sin_nombre(TIPO_INFO_VOLUMEN).and_then(|i| f3.atributos[i].valor()) {
            Some(v) if v.len() >= 12 => (v[8], v[9], l16(v, 10)),
            _ => {
                let d = dano("$Volume: falta $VOLUME_INFORMATION de 12 bytes", 12, 0);
                return Err(self.corrupto(d, "registro MFT", REG_VOLUMEN));
            }
        };
        self.version = (info.0, info.1);
        if info.0 != 3 {
            return Err(ErrorArchivos::NoSoportado);
        }
        if let Some(i) = f3.buscar_sin_nombre(TIPO_NOMBRE_VOLUMEN) {
            if let Some(v) = f3.atributos[i].valor() {
                let mut u8s = Vec::new();
                texto::utf16_a_utf8(&unidades(v, 0, v.len() / 2), &mut u8s);
                self.etiqueta = Etiqueta::nueva(&u8s);
            }
        }
        // $UpCase.
        let f10 = self.cargar(REG_MAYUSCULAS)?;
        let da = match f10.datos_sin_nombre() {
            Some(i) => f10.atributos[i].clone(),
            None => {
                let d = dano("$UpCase: no tiene datos", 1, 0);
                return Err(self.corrupto(d, "registro MFT", REG_MAYUSCULAS));
            }
        };
        if da.tam() != 131072 {
            let d = dano("$UpCase: no mide 131072 bytes (65536 unidades)", 131072, da.tam());
            return Err(self.corrupto(d, "registro MFT", REG_MAYUSCULAS));
        }
        let bytes = self.leer_atributo_completo(&da)?;
        self.mayus = unidades(&bytes, 0, 65536);
        // $Bitmap.
        let f6 = self.cargar(REG_BITMAP)?;
        match f6.datos_sin_nombre().and_then(|i| f6.atributos[i].no_res()) {
            Some(n) => {
                self.bitmap_runs = n.runs.clone();
                self.bitmap_tam = n.real;
            }
            None => {
                let d = dano("$Bitmap: no tiene $DATA no residente", 1, 0);
                return Err(self.corrupto(d, "registro MFT", REG_BITMAP));
            }
        }
        if self.bitmap_tam * 8 < self.g.total_clusteres {
            let d = dano("$Bitmap: tiene menos bits que clústeres el volumen", self.g.total_clusteres, self.bitmap_tam * 8);
            return Err(self.corrupto(d, "registro MFT", REG_BITMAP));
        }
        self.zona_mft_fin = self.g.mft_lcn + self.g.total_clusteres / 8;
        self.proximo_cluster = self.zona_mft_fin.min(self.g.total_clusteres.saturating_sub(1));
        // Archivos de `$Extend` que se mantienen.
        self.buscar_extendidos()?;
        self.detectar_nombres_cortos()?;
        Ok(info.2)
    }

    /// Si `hiberfil.sys` en la raíz guarda una imagen de hibernación.
    fn revisar_hibernacion(&mut self) -> R<bool> {
        let nombre = unidades_ascii("hiberfil.sys");
        let raiz = self.cargar(REG_RAIZ)?;
        let hallado = self.indice_buscar_nombre(&raiz, &nombre)?;
        let n = match hallado {
            Some(e) => numero_de(e.referencia),
            None => return Ok(false),
        };
        let f = match self.cargar(n) {
            Ok(f) => f,
            Err(_) => return Ok(false),
        };
        let i = match f.datos_sin_nombre() {
            Some(i) => i,
            None => return Ok(false),
        };
        let a = f.atributos[i].clone();
        if a.tam() < 4 {
            return Ok(false);
        }
        let mut cab = [0u8; 4];
        self.leer_atributo(&a, 0, &mut cab)?;
        let s = [cab[0].to_ascii_lowercase(), cab[1].to_ascii_lowercase(), cab[2].to_ascii_lowercase(), cab[3].to_ascii_lowercase()];
        Ok(&s == b"hibr")
    }

    /// Busca `$Extend\$Reparse` y `$Extend\$ObjId`, si existen.
    fn buscar_extendidos(&mut self) -> R<()> {
        self.reparse = None;
        self.idobjeto = None;
        let ext = match self.cargar(REG_EXTENDIDO) {
            Ok(f) if f.es_directorio() => f,
            _ => return Ok(()),
        };
        let r = unidades_ascii("$Reparse");
        let o = unidades_ascii("$ObjId");
        if let Some(e) = self.indice_buscar_nombre(&ext, &r)? {
            self.reparse = Some(numero_de(e.referencia));
        }
        if let Some(e) = self.indice_buscar_nombre(&ext, &o)? {
            self.idobjeto = Some(numero_de(e.referencia));
        }
        Ok(())
    }

    /// Pone o quita la marca de sucio en `$Volume`.
    pub(crate) fn marcar_sucio(&mut self, sucio: bool) -> R<()> {
        let mut f = self.cargar(REG_VOLUMEN)?;
        if let Some(i) = f.buscar_sin_nombre(TIPO_INFO_VOLUMEN) {
            if let Some(v) = f.atributos[i].valor_mut() {
                if v.len() >= 12 {
                    let b = l16(v, 10);
                    let nueva = if sucio { b | VOL_SUCIO } else { b & !VOL_SUCIO };
                    e16(v, 10, nueva);
                }
            }
        }
        self.guardar(&mut f)
    }

    pub(crate) fn vaciar_aparato(&mut self) -> R<()> {
        self.dev.aparato.vaciar()?;
        Ok(())
    }

    /// Lo que `vaciar` y el desmontaje hacen antes de pedir al aparato que
    /// lleve todo al medio: copia a los índices los tamaños y tiempos de los
    /// archivos que cambiaron.
    pub(crate) fn sincronizar_nombres(&mut self) -> R<()> {
        let pendientes = core::mem::take(&mut self.por_copiar);
        for n in pendientes {
            if self.huerfanos.contains(&n) {
                continue;
            }
            if let Ok(mut f) = self.cargar(n) {
                self.copiar_nombres_a_indices(&mut f)?;
            }
        }
        Ok(())
    }

    /// Desmonta: sincroniza, recoge los huérfanos, marca el volumen limpio y
    /// devuelve el aparato. Los errores no se pueden decir (el aparato se
    /// devuelve igual); en ese caso el volumen queda marcado sucio.
    pub fn en_aparato(mut self) -> B {
        if !self.solo_lectura {
            let mut bien = self.sincronizar_nombres().is_ok();
            let huerfanos = core::mem::take(&mut self.huerfanos);
            for n in huerfanos {
                if self.liberar_nodo(n).is_err() {
                    bien = false;
                }
            }
            if bien && self.vaciar_aparato().is_ok() && self.marcado_sucio && self.marcar_sucio(false).is_ok() {
                self.marcado_sucio = false;
            }
        }
        let _ = self.vaciar_aparato();
        self.dev.aparato
    }
}
