//! El conjunto armado: leer, escribir, sacar miembros que fallan y mantener
//! al día superbloques y mapa de bits.
//!
//! El orden que protege los datos: antes de escribir en los miembros quedan
//! en el medio los bits de la intención y la marca de «con escrituras»; antes
//! de anotar algo como hecho (limpio, sincronizado, reconstruido) se vacían
//! los datos; y un miembro que falla una escritura queda anotado fuera en los
//! demás antes de que la escritura se dé por buena.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::llamada;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use comun::paridad;

use crate::firmware::{Externo, Formato, Grupo, Plaza, Situacion, salud};
use crate::geometria::{Fila, Geometria};
use crate::mapabits::Mapa;
use crate::miembro::{Miembro, SECTOR_MALO};
use crate::superbloque::{self as sbq, Super};
use crate::{Avance, ErrorRaid, Estado, EstadoMiembro, MiembroEstado, Operacion};

/// Sectores que se procesan juntos donde no hay franja que mande.
pub(crate) const TRAMO: u64 = 256;
/// Con más bits puestos que estos, `vaciar` los limpia: acota lo que habría
/// que sincronizar tras un corte.
const BITS_ACUMULADOS: u64 = 256;
/// Miembros que se anotan en la tabla de papeles al menos.
const NUMEROS_MINIMOS: u32 = 128;
const AVISOS_MAXIMOS: usize = 128;

pub(crate) struct Comprobacion {
    pub en: u64,
    pub diferencias: u64,
    pub reparar: bool,
}

/// Un conjunto RAID, que es a su vez un aparato de bloques.
pub struct Conjunto<D: AparatoBloques + ?Sized = dyn AparatoBloques> {
    pub(crate) miembros: Vec<Option<Miembro<D>>>,
    pub(crate) geo: Geometria,
    pub(crate) uuid: [u8; 16],
    /// Sectores por miembro que dice el superbloque.
    pub(crate) tamano: u64,
    pub(crate) eventos: u64,
    /// Sectores de 512 bytes por bloque del conjunto.
    pub(crate) bsec: u64,
    pub(crate) solo_lectura: bool,
    /// Los metadatos son de un firmware y los lleva su grupo.
    pub(crate) externo: Option<Externo<D>>,
    /// Hubo escrituras desde el último punto limpio.
    pub(crate) sucio: bool,
    /// Por dónde va la sincronización pendiente, si la hay.
    pub(crate) pendiente: Option<u64>,
    pub(crate) mapa: Option<Mapa>,
    /// Qué tramos del mapa faltan por sincronizar.
    pub(crate) por_sincronizar: Option<Mapa>,
    pub(crate) comprobacion: Option<Comprobacion>,
    /// Cambió algo que los superbloques aún no dicen.
    pub(crate) meta_pendiente: bool,
    /// Sectores avanzados desde el último punto guardado.
    pub(crate) sin_guardar: u64,
    pub(crate) avisos: Vec<String>,
    pub(crate) ultimo_error: Option<ErrorRaid>,
}

fn ahora() -> u64 {
    let ns = llamada::reloj_pared().unwrap_or(0).max(0) as u64;
    (ns / 1_000_000_000) & 0xff_ffff_ffff | (ns % 1_000_000_000 / 1000) << 40
}

impl<D: AparatoBloques + ?Sized> Conjunto<D> {
    pub(crate) fn miembro(&mut self, i: usize) -> &mut Miembro<D> {
        // Los índices salen de recorrer la propia lista.
        self.miembros[i].as_mut().expect("índice de un miembro quitado")
    }

    pub(crate) fn indices(&self, cual: impl Fn(&Miembro<D>) -> bool) -> Vec<usize> {
        self.miembros.iter().enumerate().filter(|(_, m)| m.as_ref().is_some_and(&cual)).map(|(i, _)| i).collect()
    }

    pub(crate) fn en_lugar(&self, lugar: u32) -> Option<usize> {
        self.miembros.iter().position(|m| m.as_ref().is_some_and(|m| m.presente() && m.lugar == Some(lugar)))
    }

    /// El miembro del lugar `lugar` si tiene ese tramo para leer.
    pub(crate) fn util_en(&self, lugar: u32, en: u64, cuantos: u64) -> Option<usize> {
        self.en_lugar(lugar).filter(|&i| self.miembros[i].as_ref().is_some_and(|m| m.util(en, cuantos)))
    }

    /// Lugares sin un miembro al día, sin contar `excepto`.
    pub(crate) fn sin_al_dia(&self, excepto: Option<usize>) -> Vec<bool> {
        let mut faltan = vec![true; self.geo.lugares as usize];
        for (i, m) in self.miembros.iter().enumerate() {
            if let Some(m) = m {
                if let (true, Some(l), true) = (m.al_dia(), m.lugar, excepto != Some(i)) {
                    faltan[l as usize] = false;
                }
            }
        }
        faltan
    }

    pub(crate) fn degradado(&self) -> bool {
        self.sin_al_dia(None).iter().any(|f| *f)
    }

    pub(crate) fn avisar(&mut self, texto: String) {
        if self.avisos.len() >= AVISOS_MAXIMOS {
            self.avisos.remove(0);
        }
        self.avisos.push(texto);
    }

    /// Los fallos y correcciones ocurridos desde la última vez.
    pub fn tomar_avisos(&mut self) -> Vec<String> {
        core::mem::take(&mut self.avisos)
    }

    /// El detalle del último error devuelto.
    pub fn ultimo_error(&self) -> Option<&ErrorRaid> {
        self.ultimo_error.as_ref()
    }

    /// Sacar el miembro `i` no deja datos sin ninguna copia.
    fn prescindible(&self, i: usize) -> bool {
        match &self.miembros[i] {
            Some(m) if m.al_dia() => self.geo.recuperable(&self.sin_al_dia(Some(i))) && self.otro_volumen(m.numero).is_none(),
            Some(m) => self.otro_volumen(m.numero).is_none(),
            None => true,
        }
    }

    /// Otro volumen del mismo grupo del firmware que se perdería sin ese disco:
    /// para el firmware, un disco falla entero.
    fn otro_volumen(&self, numero: u32) -> Option<String> {
        let e = self.externo.as_ref()?;
        e.grupo.try_borrow().ok()?.otro_que_lo_necesita(e.v, numero as usize)
    }

    /// Saca un miembro que falló. `false` si es la última copia: sigue dentro
    /// y el error va a quien pidió la operación.
    pub(crate) fn fallar(&mut self, i: usize, causa: String) -> bool {
        if self.miembros[i].as_ref().is_none_or(|m| m.fallido.is_some()) {
            return true;
        }
        if !self.prescindible(i) {
            self.avisar(format!("el miembro {} falló ({}) y no se puede sacar: tiene la última copia", i, causa));
            return false;
        }
        self.avisar(format!("el miembro {} queda fuera: {}", i, causa));
        let m = self.miembro(i);
        m.fallido = Some(causa);
        m.hasta = None;
        self.meta_pendiente = true;
        true
    }

    /// Escribe el mapa de bits (las páginas cambiadas) en el miembro `i`.
    fn escribir_mapa_en(&mut self, i: usize) -> Result<(), ErrorBloques> {
        let Some(mapa) = &self.mapa else { return Ok(()) };
        let m = self.miembros[i].as_mut().expect("índice de un miembro quitado");
        if self.externo.is_some() && m.super_sector == 0 {
            return Ok(());
        }
        let base = m.super_sector.wrapping_add_signed(i64::from(mapa.desde_sb));
        for (desde, pagina) in mapa.paginas_sucias(m.ap.tamano_bloque()) {
            sbq::escribir_sectores(&mut *m.ap, base + desde as u64 / 512, &pagina)?;
        }
        Ok(())
    }

    fn armar_superbloque(&self, m: &Miembro<D>, ahora: u64, numeros: u32, papeles: &[(u32, u16)]) -> Super {
        let mut sb = m.sb.clone();
        let mut rasgos = sb.u32(sbq::RASGOS) & !(sbq::RASGO_MAPA | sbq::RASGO_RECUPERANDO | sbq::RASGO_MALOS | sbq::RASGO_RECUPERA_POR_MAPA);
        if let Some(mapa) = &self.mapa {
            rasgos |= sbq::RASGO_MAPA;
            sb.poner32(sbq::MAPA, mapa.desde_sb as u32);
        }
        if let Some(h) = m.hasta {
            rasgos |= sbq::RASGO_RECUPERANDO;
            sb.poner64(sbq::RECUPERADO, h);
        } else {
            sb.poner64(sbq::RECUPERADO, 0);
        }
        if !m.malos.is_empty() {
            rasgos |= sbq::RASGO_MALOS;
        }
        sb.poner32(sbq::RASGOS, rasgos);
        sb.poner32(sbq::LUGARES, self.geo.lugares);
        sb.poner64(sbq::TAMANO, self.tamano);
        sb.poner64(sbq::DATOS_DESDE, m.datos_desde);
        sb.poner64(sbq::DATOS_SECTORES, m.datos_sectores);
        sb.poner32(sbq::CORREGIDAS, m.corregidas);
        sb.poner64(sbq::ACTUALIZADO, ahora);
        sb.poner64(sbq::EVENTOS, self.eventos);
        // Con escrituras desde el último punto limpio no se puede dar nada
        // por sincronizado.
        sb.poner64(sbq::SINCRONIZADO, if self.sucio && self.geo.nivel.redundante() { 0 } else { self.pendiente.unwrap_or(u64::MAX) });
        sb.poner32(sbq::NUMEROS, numeros);
        for n in 0..numeros {
            sb.poner_papel(n, sbq::PAPEL_FALLIDO);
        }
        for &(n, p) in papeles {
            sb.poner_papel(n, p);
        }
        sb.sellar();
        sb
    }

    /// Escribe el miembro `i`: mapa, lista de malos y superbloque, con los
    /// datos anteriores ya en el medio.
    fn guardar_en(&mut self, i: usize, ahora: u64, numeros: u32, papeles: &[(u32, u16)]) -> Result<(), (&'static str, ErrorBloques)> {
        let m = self.miembro(i);
        m.ap.vaciar().map_err(|e| ("vaciar", e))?;
        self.escribir_mapa_en(i).map_err(|e| ("escribir el mapa de bits", e))?;
        let sb = self.armar_superbloque(self.miembros[i].as_ref().expect("índice de un miembro quitado"), ahora, numeros, papeles);
        let m = self.miembro(i);
        if m.malos_sucios {
            m.guardar_malos().map_err(|e| ("escribir la lista de sectores malos", e))?;
        }
        sbq::escribir_sectores(&mut *m.ap, m.super_sector, &sb.0).map_err(|e| ("escribir el superbloque", e))?;
        m.ap.vaciar().map_err(|e| ("vaciar", e))?;
        m.sb = sb;
        m.malos_sucios = false;
        Ok(())
    }

    /// Anota el estado en todos los miembros que siguen dentro. Si alguno no
    /// se deja escribir, sale y se vuelve a anotar en los demás.
    pub(crate) fn guardar(&mut self) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            self.meta_pendiente = false;
            return Ok(());
        }
        if self.externo.is_some() {
            return self.guardar_externo();
        }
        loop {
            self.eventos += 1;
            let entero = !self.degradado();
            let punto = self.comprobacion.as_ref().map(|c| (c.en, c.diferencias, c.reparar));
            if let Some(mapa) = &mut self.mapa {
                mapa.poner_eventos(self.eventos, entero);
                mapa.poner_punto(punto);
            }
            let dentro = self.indices(|m| m.fallido.is_none());
            let papeles: Vec<(u32, u16)> = self
                .miembros
                .iter()
                .flatten()
                .filter(|m| m.fallido.is_none())
                .map(|m| (m.numero, m.lugar.map_or(sbq::PAPEL_REPUESTO, |l| l as u16)))
                .collect();
            let numeros = papeles.iter().map(|p| p.0 + 1).max().unwrap_or(0).max(NUMEROS_MINIMOS);
            let t = ahora();
            let mut fallos = Vec::new();
            for &i in &dentro {
                if let Err((que, causa)) = self.guardar_en(i, t, numeros, &papeles) {
                    fallos.push((i, que, causa));
                }
            }
            if fallos.is_empty() {
                break;
            }
            for (i, que, causa) in fallos {
                if !self.fallar(i, format!("no se pudo {}: {:?}", que, causa)) {
                    let e = ErrorRaid::Miembro { miembro: i, sector: 0, operacion: que, causa };
                    return Err(e);
                }
            }
        }
        if let Some(mapa) = &mut self.mapa {
            mapa.escritas();
        }
        self.meta_pendiente = false;
        self.sin_guardar = 0;
        Ok(())
    }

    /// En qué está el conjunto, para los metadatos del firmware.
    fn situacion(&self) -> Situacion {
        let mut desde = Vec::new();
        let plazas: Vec<Plaza> = (0..self.geo.lugares)
            .map(|l| match self.en_lugar(l).and_then(|i| self.miembros[i].as_ref()) {
                Some(m) => {
                    desde.push(m.datos_desde);
                    m.hasta.map_or(Plaza::AlDia(m.numero as usize), |h| Plaza::Rehaciendo(m.numero as usize, h))
                }
                None => {
                    desde.push(0);
                    Plaza::Fuera(self.miembros.iter().flatten().rev().find(|m| m.fallido.is_some() && m.lugar == Some(l)).map(|m| m.numero as usize))
                }
            })
            .collect();
        let hoy: Vec<bool> = plazas.iter().map(|p| !matches!(p, Plaza::AlDia(_))).collect();
        let al_final: Vec<bool> = plazas.iter().map(|p| matches!(p, Plaza::Fuera(_))).collect();
        Situacion {
            desde,
            dev: self.geo.dev,
            redundante: self.geo.nivel.redundante(),
            sucio: self.sucio,
            pendiente: self.pendiente,
            hoy: salud(&self.geo, &hoy),
            al_final: salud(&self.geo, &al_final),
            malos: self.miembros.iter().flatten().filter(|m| m.presente()).map(|m| (m.numero as usize, m.malos.clone())).collect(),
            plazas,
        }
    }

    /// Saca los discos que otro volumen del grupo ya dio por fallidos.
    pub(crate) fn revisar_grupo(&mut self) {
        let Some(e) = &self.externo else { return };
        let grupo = e.grupo.clone();
        for i in self.indices(|m| m.presente()) {
            let numero = self.miembro(i).numero as usize;
            if grupo.borrow().fuera(numero) {
                self.fallar(i, String::from("falló en otro volumen del mismo grupo"));
            }
        }
    }

    /// Como `guardar`, en los metadatos del firmware.
    fn guardar_externo(&mut self) -> Result<(), ErrorRaid> {
        let Some((grupo, v)) = self.externo.as_ref().map(|e| (e.grupo.clone(), e.v)) else { return Ok(()) };
        loop {
            self.revisar_grupo();
            let dentro = self.indices(|m| m.presente());
            let mut fallos: Vec<(usize, &'static str, ErrorBloques)> = Vec::new();
            for &i in &dentro {
                let r = self.miembro(i).ap.vaciar().map_err(|e| ("vaciar", e));
                let r = r.and_then(|()| self.escribir_mapa_en(i).map_err(|e| ("escribir el registro de regiones sucias", e)));
                if let Err((que, causa)) = r {
                    fallos.push((i, que, causa));
                }
            }
            if fallos.is_empty() {
                let r = grupo.borrow_mut().guardar(v, self.situacion(), self.mapa.as_ref().map(|m| m.cabecera()));
                let de_los_discos = r?;
                for (disco, que, causa) in de_los_discos {
                    if let Some(&i) = dentro.iter().find(|&&i| self.miembros[i].as_ref().is_some_and(|m| m.numero as usize == disco)) {
                        fallos.push((i, que, causa));
                    }
                }
            }
            if fallos.is_empty() {
                break;
            }
            for (i, que, causa) in fallos {
                if !self.fallar(i, format!("no se pudo {}: {:?}", que, causa)) {
                    return Err(ErrorRaid::Miembro { miembro: i, sector: 0, operacion: que, causa });
                }
            }
        }
        self.eventos = grupo.borrow().generacion(v);
        let entero = !self.degradado();
        if let Some(mapa) = &mut self.mapa {
            mapa.poner_eventos(self.eventos, entero);
            mapa.escritas();
        }
        for m in self.miembros.iter_mut().flatten() {
            m.malos_sucios = false;
        }
        self.meta_pendiente = false;
        self.sin_guardar = 0;
        Ok(())
    }

    fn guardar_si_hace_falta(&mut self) -> Result<(), ErrorRaid> {
        if self.meta_pendiente || self.miembros.iter().flatten().any(|m| m.fallido.is_none() && m.malos_sucios) {
            self.guardar()?;
        }
        Ok(())
    }

    /// Vacía los miembros y saca los que no pueden.
    pub(crate) fn vaciar_miembros(&mut self) -> Result<(), ErrorRaid> {
        for i in self.indices(|m| m.fallido.is_none()) {
            if let Err(causa) = self.miembro(i).ap.vaciar() {
                if !self.fallar(i, format!("no se pudo vaciar: {:?}", causa)) {
                    return Err(ErrorRaid::Miembro { miembro: i, sector: 0, operacion: "vaciar", causa });
                }
            }
        }
        self.guardar_si_hace_falta()
    }

    /// Antes de cambiar algo en `[desde, hasta)` del espacio de
    /// sincronización: la intención queda en el medio.
    pub(crate) fn preparar(&mut self, desde: u64, hasta: u64) -> Result<(), ErrorRaid> {
        if !self.geo.nivel.redundante() {
            return Ok(());
        }
        if self.mapa.as_mut().is_some_and(|m| m.marcar(desde, hasta)) {
            for i in self.indices(|m| m.fallido.is_none()) {
                let r = self.escribir_mapa_en(i).and_then(|()| self.miembro(i).ap.vaciar());
                if let Err(causa) = r {
                    if !self.fallar(i, format!("no se pudo escribir el mapa de bits: {:?}", causa)) {
                        return Err(ErrorRaid::Miembro { miembro: i, sector: desde, operacion: "escribir el mapa de bits", causa });
                    }
                }
            }
            if let Some(mapa) = &mut self.mapa {
                mapa.escritas();
            }
        }
        if !self.sucio {
            self.sucio = true;
            self.meta_pendiente = true;
        }
        self.guardar_si_hace_falta()
    }

    /// Punto limpio: datos en el medio, se quitan las intenciones cumplidas y
    /// se guarda por dónde va todo. Sin un miembro no se quita ningún bit,
    /// para que se le pueda volver a sumar poniendo al día solo lo marcado.
    pub(crate) fn asentar(&mut self) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            return Ok(());
        }
        self.vaciar_miembros()?;
        self.sucio = false;
        if !self.degradado() {
            if let Some(mapa) = &mut self.mapa {
                mapa.dejar(self.pendiente.and(self.por_sincronizar.as_ref()));
            }
        }
        self.guardar()
    }

    /// Si hay algo que un punto limpio cambiaría.
    pub(crate) fn hay_que_asentar(&self) -> bool {
        let sobran = self.pendiente.is_none() && !self.degradado() && self.mapa.as_ref().is_some_and(|m| m.puestos() > 0);
        !self.solo_lectura && (self.sucio || sobran)
    }

    /// Escribe de nuevo en `i` lo que no se le pudo leer.
    pub(crate) fn corregir(&mut self, i: usize, en: u64, datos: &[u8]) {
        if self.solo_lectura {
            return;
        }
        match self.miembro(i).escribir(en, datos) {
            Ok(()) => {
                let m = self.miembro(i);
                m.corregidas += 1;
                self.avisar(format!("el miembro {} no pudo leer el sector {}: se reescribió desde los demás", i, en));
            }
            Err(e) => {
                self.fallar(i, format!("falló al reescribir el sector {} que no podía leer: {:?}", en, e));
            }
        }
    }

    /// Lee de la primera copia que responda y repara las que no.
    pub(crate) fn leer_copias(&mut self, copias: &[(u32, u64)], destino: &mut [u8], sector: u64) -> Result<(), ErrorRaid> {
        let cuantos = destino.len() as u64 / 512;
        let mut cuales: Vec<(usize, u64)> = copias.iter().filter_map(|&(l, en)| self.util_en(l, en, cuantos).map(|i| (i, en))).collect();
        // Los marcados «preferir no leer» van al final; los demás se turnan.
        cuales.sort_by_key(|&(i, _)| self.miembros[i].as_ref().is_some_and(|m| m.sb.0[sbq::BANDERAS] & 1 != 0));
        let buenas = cuales.iter().filter(|&&(i, _)| self.miembros[i].as_ref().is_some_and(|m| m.sb.0[sbq::BANDERAS] & 1 == 0)).count();
        if buenas > 1 {
            cuales[..buenas].rotate_left((sector / TRAMO % buenas as u64) as usize);
        }
        let mut malas: Vec<(usize, u64)> = Vec::new();
        let mut error = None;
        for (i, en) in cuales {
            match self.miembro(i).leer(en, destino) {
                Ok(()) => {
                    for (m, en_mala) in malas {
                        self.corregir(m, en_mala, destino);
                    }
                    return Ok(());
                }
                Err(causa) => {
                    error = Some(ErrorRaid::Miembro { miembro: i, sector: en, operacion: "leer", causa });
                    if causa != ErrorBloques::Aparato(SECTOR_MALO) {
                        malas.push((i, en));
                    }
                }
            }
        }
        Err(error.unwrap_or_else(|| ErrorRaid::Perdido { sector, causa: String::from("ningún miembro presente tiene esos datos") }))
    }

    /// Escribe en todas las copias presentes. Las que fallan salen; vale si
    /// alguna copia legible quedó escrita.
    fn escribir_copias(&mut self, copias: &[(u32, u64)], origen: &[u8], sector: u64) -> Result<(), ErrorRaid> {
        let cuantos = origen.len() as u64 / 512;
        let mut escrita = false;
        let mut fallos = Vec::new();
        for &(lugar, en) in copias {
            let Some(i) = self.en_lugar(lugar) else { continue };
            let m = self.miembro(i);
            match m.escribir(en, origen) {
                Ok(()) => escrita |= m.util(en, cuantos),
                Err(causa) => fallos.push((i, en, causa)),
            }
        }
        for (i, en, causa) in fallos {
            if !self.fallar(i, format!("falló al escribir en el sector {}: {:?}", en, causa)) {
                return Err(ErrorRaid::Miembro { miembro: i, sector: en, operacion: "escribir", causa });
            }
        }
        if escrita {
            Ok(())
        } else {
            Err(ErrorRaid::Perdido { sector, causa: String::from("ninguna copia quedó escrita") })
        }
    }

    /// Lee `largo` sectores desde `en` de una fila de paridad y rearma las
    /// franjas de datos que no se pueden leer. `quiere` dice cuáles interesan:
    /// si todas se leen, las demás no se tocan.
    pub(crate) fn leer_fila(&mut self, fila: &Fila, en: u64, largo: u64, quiere: &[bool]) -> Result<Franjas, ErrorRaid> {
        let bytes = (largo * 512) as usize;
        let nd = fila.datos.len();
        let mut f = Franjas { datos: vec![Vec::new(); nd], p: None, q: None, malas: Vec::new() };
        let mut faltan = Vec::new();
        let mut causas = String::new();
        let mut hecha = vec![false; nd];
        for todas in [false, true] {
            for k in 0..nd {
                if hecha[k] || !(todas || quiere[k]) {
                    continue;
                }
                hecha[k] = true;
                f.datos[k] = vec![0u8; bytes];
                if !self.leer_franja(fila.datos[k], Cual::Dato(k), en, &mut f.datos[k], &mut f.malas, &mut causas) {
                    faltan.push(k);
                }
            }
            if faltan.is_empty() {
                return Ok(f);
            }
        }
        for (lugar, cual) in [(Some(fila.p), Cual::P), (fila.q, Cual::Q)] {
            let Some(lugar) = lugar else { continue };
            let mut franja = vec![0u8; bytes];
            if self.leer_franja(lugar, cual, en, &mut franja, &mut f.malas, &mut causas) {
                match cual {
                    Cual::P => f.p = Some(franja),
                    _ => f.q = Some(franja),
                }
            }
        }
        let hay = usize::from(f.p.is_some()) + usize::from(f.q.is_some());
        if faltan.len() > hay {
            let causa = format!("faltan {} franjas de datos de la fila y quedan {} de paridad{}", faltan.len(), hay, causas);
            return Err(ErrorRaid::Perdido { sector: en, causa });
        }
        rearmar(&mut f, &fila.orden, &faltan);
        Ok(f)
    }

    fn leer_franja(&mut self, lugar: u32, cual: Cual, en: u64, destino: &mut [u8], malas: &mut Vec<(usize, Cual)>, causas: &mut String) -> bool {
        let Some(i) = self.util_en(lugar, en, destino.len() as u64 / 512) else { return false };
        match self.miembro(i).leer(en, destino) {
            Ok(()) => true,
            Err(e) => {
                causas.push_str(&format!("; el miembro {} no la leyó: {:?}", i, e));
                malas.push((i, cual));
                false
            }
        }
    }

    /// Repara lo que no se pudo leer de una fila con lo rearmado.
    pub(crate) fn corregir_fila(&mut self, fila: &Fila, f: &Franjas, en: u64) {
        for &(i, cual) in &f.malas {
            let contenido = match cual {
                Cual::Dato(k) => Some(f.datos[k].clone()),
                // La paridad solo se recalcula si están todos los datos.
                _ if f.datos.iter().all(|d| !d.is_empty()) => {
                    let (p, q) = calcular(&f.datos, &fila.orden, fila.q.is_some());
                    if cual == Cual::P { Some(p) } else { q }
                }
                _ => None,
            };
            if let Some(c) = contenido {
                self.corregir(i, en, &c);
            }
        }
    }

    fn leer_paridad(&mut self, sector: u64, destino: &mut [u8]) -> Result<(), ErrorRaid> {
        let trozo = self.geo.trozo;
        let nd = self.geo.datos_por_fila();
        let franja = sector / trozo;
        let (r, k) = (franja / nd, (franja % nd) as usize);
        let en = r * trozo + sector % trozo;
        let largo = destino.len() as u64 / 512;
        let fila = self.geo.fila(r);
        if let Some(i) = self.util_en(fila.datos[k], en, largo) {
            if self.miembro(i).leer(en, destino).is_ok() {
                return Ok(());
            }
        }
        let mut quiere = vec![false; nd as usize];
        quiere[k] = true;
        let f = self.leer_fila(&fila, en, largo, &quiere)?;
        destino.copy_from_slice(&f.datos[k]);
        self.corregir_fila(&fila, &f, en);
        Ok(())
    }

    /// Escribe `datos` en la fila `r`, desde el sector `desde` de sus datos.
    fn escribir_fila(&mut self, r: u64, desde: u64, datos: &[u8]) -> Result<(), ErrorRaid> {
        let trozo = self.geo.trozo;
        let fila = self.geo.fila(r);
        let nd = fila.datos.len();
        let hasta = desde + datos.len() as u64 / 512;
        // Qué parte de cada franja cambia.
        let partes: Vec<Option<(u64, u64)>> = (0..nd as u64)
            .map(|k| {
                let a = desde.max(k * trozo);
                let b = hasta.min((k + 1) * trozo);
                (a < b).then(|| (a - k * trozo, b - k * trozo))
            })
            .collect();
        // La paridad se rehace en la unión de esas partes.
        let lo = partes.iter().flatten().map(|p| p.0).min().unwrap_or(0);
        let hi = partes.iter().flatten().map(|p| p.1).max().unwrap_or(0);
        let en = r * trozo + lo;
        let bytes = ((hi - lo) * 512) as usize;
        let quiere: Vec<bool> = partes.iter().map(|p| *p != Some((lo, hi))).collect();
        let mut f = if quiere.iter().any(|q| *q) {
            self.leer_fila(&fila, en, hi - lo, &quiere)?
        } else {
            Franjas { datos: vec![Vec::new(); nd], p: None, q: None, malas: Vec::new() }
        };
        for (k, parte) in partes.iter().enumerate() {
            let Some((a, b)) = *parte else { continue };
            if f.datos[k].is_empty() {
                f.datos[k] = vec![0u8; bytes];
            }
            let origen = ((k as u64 * trozo + a - desde) * 512) as usize;
            let largo = ((b - a) * 512) as usize;
            let dentro = ((a - lo) * 512) as usize;
            f.datos[k][dentro..dentro + largo].copy_from_slice(&datos[origen..origen + largo]);
        }
        let (p, q) = calcular(&f.datos, &fila.orden, fila.q.is_some());

        let mut fallos = Vec::new();
        let mut poner = |c: &mut Conjunto<D>, lugar: u32, en: u64, d: &[u8]| {
            if let Some(i) = c.en_lugar(lugar) {
                if let Err(causa) = c.miembro(i).escribir(en, d) {
                    fallos.push((i, en, causa));
                }
            }
        };
        for k in 0..nd {
            // Una franja que no se pudo leer se reescribe entera.
            if f.malas.iter().any(|m| m.1 == Cual::Dato(k)) {
                poner(self, fila.datos[k], en, &f.datos[k]);
            } else if let Some((a, b)) = partes[k] {
                let d = &f.datos[k][((a - lo) * 512) as usize..((b - lo) * 512) as usize];
                poner(self, fila.datos[k], r * trozo + a, d);
            }
        }
        poner(self, fila.p, en, &p);
        if let (Some(lugar), Some(q)) = (fila.q, &q) {
            poner(self, lugar, en, q);
        }
        for (i, en, causa) in fallos {
            if !self.fallar(i, format!("falló al escribir en el sector {}: {:?}", en, causa)) {
                return Err(ErrorRaid::Miembro { miembro: i, sector: en, operacion: "escribir", causa });
            }
        }
        if !self.geo.recuperable(&self.sin_al_dia(None)) {
            return Err(ErrorRaid::Perdido { sector: en, causa: String::from("faltan más miembros de los que la paridad cubre") });
        }
        Ok(())
    }

    fn leer_datos(&mut self, mut sector: u64, destino: &mut [u8]) -> Result<(), ErrorRaid> {
        let mut hecho = 0;
        while hecho < destino.len() {
            let queda = ((destino.len() - hecho) / 512) as u64;
            let n = if self.geo.con_paridad() {
                let n = queda.min(self.geo.trozo - sector % self.geo.trozo);
                self.leer_paridad(sector, &mut destino[hecho..hecho + (n * 512) as usize])?;
                n
            } else {
                let (n, copias) = self.geo.tramo(sector, queda);
                self.leer_copias(&copias, &mut destino[hecho..hecho + (n * 512) as usize], sector)?;
                n
            };
            sector += n;
            hecho += (n * 512) as usize;
        }
        Ok(())
    }

    fn escribir_datos(&mut self, mut sector: u64, origen: &[u8]) -> Result<(), ErrorRaid> {
        self.revisar_grupo();
        let fin = sector + origen.len() as u64 / 512;
        let fila_de_datos = self.geo.trozo * if self.geo.con_paridad() { self.geo.datos_por_fila() } else { 0 };
        if self.geo.con_paridad() {
            self.preparar(sector / fila_de_datos * self.geo.trozo, fin.div_ceil(fila_de_datos) * self.geo.trozo)?;
        } else {
            self.preparar(sector, fin)?;
        }
        let mut hecho = 0;
        while hecho < origen.len() {
            let queda = ((origen.len() - hecho) / 512) as u64;
            let n = if self.geo.con_paridad() {
                let dentro = sector % fila_de_datos;
                let n = queda.min(fila_de_datos - dentro);
                self.escribir_fila(sector / fila_de_datos, dentro, &origen[hecho..hecho + (n * 512) as usize])?;
                n
            } else {
                let (n, copias) = self.geo.tramo(sector, queda);
                let parte = &origen[hecho..hecho + (n * 512) as usize];
                if self.geo.nivel.redundante() {
                    self.escribir_copias(&copias, parte, sector)?;
                } else {
                    let (lugar, en) = copias[0];
                    let i = self.en_lugar(lugar).ok_or_else(|| ErrorRaid::Perdido { sector, causa: format!("falta el miembro del lugar {}", lugar) })?;
                    self.miembro(i).escribir(en, parte).map_err(|causa| ErrorRaid::Miembro { miembro: i, sector: en, operacion: "escribir", causa })?;
                }
                n
            };
            sector += n;
            hecho += (n * 512) as usize;
        }
        // Lo que falló queda anotado fuera antes de dar la escritura por buena.
        self.guardar_si_hace_falta()
    }

    pub(crate) fn anotar(&mut self, e: ErrorRaid) -> ErrorBloques {
        let codigo = e.codigo();
        self.ultimo_error = Some(e);
        ErrorBloques::Aparato(codigo)
    }

    /// Cuánto falta del trabajo de fondo.
    pub(crate) fn resumen(&self) -> Avance {
        let bsec = self.bsec;
        let (operacion, hecho, total) = if let Some(en) = self.pendiente {
            (Operacion::Resincronizacion, en, self.geo.espacio_sinc())
        } else if let Some(h) = self.miembros.iter().flatten().filter_map(|m| m.hasta).min() {
            (Operacion::Reconstruccion, h, self.geo.dev)
        } else if let Some(c) = &self.comprobacion {
            (if c.reparar { Operacion::Reparacion } else { Operacion::Comprobacion }, c.en, self.geo.espacio_sinc())
        } else {
            (Operacion::Nada, 0, 0)
        };
        Avance {
            operacion,
            hecho: hecho / bsec,
            total: total / bsec,
            terminado: operacion == Operacion::Nada,
            diferencias: self.comprobacion.as_ref().map_or(0, |c| c.diferencias),
            perdidos: 0,
        }
    }

    pub fn estado(&self) -> Estado {
        let miembros = self
            .miembros
            .iter()
            .enumerate()
            .filter_map(|(indice, m)| {
                let m = m.as_ref()?;
                let estado = match (&m.fallido, m.lugar, m.hasta) {
                    (Some(motivo), _, _) => EstadoMiembro::Fallido { motivo: motivo.clone() },
                    (None, None, _) => EstadoMiembro::Repuesto,
                    (None, Some(_), Some(h)) => EstadoMiembro::Reconstruyendo { hasta: h * 512 },
                    (None, Some(_), None) => EstadoMiembro::AlDia,
                };
                let lugar = m.lugar.filter(|_| m.fallido.is_none());
                Some(MiembroEstado { indice, lugar, estado, corregidas: m.corregidas, malos: m.malos.len() })
            })
            .collect();
        let (nombre, version_trozo) = self.miembros.iter().flatten().find(|m| m.fallido.is_none()).map_or((String::new(), 0), |m| (m.sb.nombre(), m.sb.u32(sbq::TROZO)));
        Estado {
            nivel: self.geo.nivel,
            uuid: self.uuid,
            nombre,
            lugares: self.geo.lugares,
            faltan: (0..self.geo.lugares).filter(|&l| self.en_lugar(l).is_none()).collect(),
            miembros,
            degradado: self.degradado(),
            limpio: !self.sucio && self.pendiente.is_none(),
            solo_lectura: self.solo_lectura,
            pendiente: self.resumen(),
            eventos: self.eventos,
            trozo: version_trozo * 512,
            repuestos: self.externo.as_ref().map(|e| e.grupo.borrow().series_de_repuesto()).unwrap_or_default(),
        }
    }

    /// El formato del firmware que hizo el volumen, si lo hizo uno.
    pub fn formato_firmware(&self) -> Option<Formato> {
        self.grupo().map(|g| g.formato())
    }

    /// El grupo de discos del firmware del que es este volumen.
    pub fn grupo(&self) -> Option<Grupo<D>> {
        self.externo.as_ref().map(Grupo::de)
    }

    /// Cuántos miembros fallaron y siguen en la lista.
    pub fn caidos(&self) -> usize {
        self.miembros.iter().flatten().filter(|m| m.fallido.is_some()).count()
    }

    /// Cuál de los volúmenes de su grupo es.
    pub fn volumen_del_grupo(&self) -> Option<usize> {
        self.externo.as_ref().map(|e| e.v)
    }

    /// Da por fallido el miembro `i`.
    pub fn marcar_fallido(&mut self, i: usize) -> Result<(), ErrorRaid> {
        if self.solo_lectura {
            return Err(ErrorRaid::SoloLectura);
        }
        match self.miembros.get(i) {
            Some(Some(m)) if m.fallido.is_none() => {}
            _ => return Err(ErrorRaid::Argumento(format!("no hay un miembro {} dentro del conjunto", i))),
        }
        if !self.fallar(i, String::from("marcado fallido a pedido")) {
            let otro = self.miembros[i].as_ref().and_then(|m| self.otro_volumen(m.numero));
            return Err(ErrorRaid::Argumento(match otro {
                Some(nombre) => format!("el disco del miembro {} falla entero y «{}» lo necesita", i, nombre),
                None => format!("el miembro {} tiene la última copia de algunos datos", i),
            }));
        }
        self.activar_repuestos();
        self.guardar()
    }

    /// Entrega el aparato de un miembro fallido o de un repuesto.
    pub fn quitar(&mut self, i: usize) -> Result<Box<D>, ErrorRaid> {
        match self.miembros.get(i) {
            Some(Some(m)) if !m.presente() => {}
            Some(Some(_)) => return Err(ErrorRaid::Argumento(format!("el miembro {} está en uso: primero hay que darlo por fallido", i))),
            _ => return Err(ErrorRaid::Argumento(format!("no hay un miembro {}", i))),
        }
        let m = self.miembros[i].take().ok_or_else(|| ErrorRaid::Argumento(format!("no hay un miembro {}", i)))?;
        // Un repuesto está en la tabla de papeles de los demás.
        if m.fallido.is_none() {
            self.guardar()?;
        }
        Ok(m.ap)
    }

    /// Deja todo anotado y devuelve los aparatos, en el orden de sus índices.
    /// Un miembro que falla al detener queda fuera, anotado en los demás.
    pub fn detener(mut self) -> Vec<Box<D>> {
        // El error ya sacó al miembro que se pudo sacar; lo que quede a
        // medias sigue marcado como tal en el disco y se rehace al armar.
        let _ = self.asentar();
        self.miembros.into_iter().flatten().map(|m| m.ap).collect()
    }
}

/// Las franjas de una fila leídas o rearmadas; vacías las que no hicieron falta.
pub(crate) struct Franjas {
    pub datos: Vec<Vec<u8>>,
    pub p: Option<Vec<u8>>,
    pub q: Option<Vec<u8>>,
    /// Las que un miembro presente no pudo leer.
    pub malas: Vec<(usize, Cual)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cual {
    Dato(usize),
    P,
    Q,
}

/// P y, si `con_q`, Q de todas las franjas de datos.
pub(crate) fn calcular(datos: &[Vec<u8>], orden: &[usize], con_q: bool) -> (Vec<u8>, Option<Vec<u8>>) {
    let n = datos[0].len();
    let mut p = vec![0u8; n];
    for d in datos {
        paridad::sumar(&mut p, d);
    }
    let q = con_q.then(|| {
        let mut q = vec![0u8; n];
        for (d, &i) in datos.iter().zip(orden) {
            paridad::sumar_por(&mut q, d, i);
        }
        q
    });
    (p, q)
}

/// Rearma las franjas `faltan` (una o dos) con la paridad que haya en `f`.
fn rearmar(f: &mut Franjas, orden: &[usize], faltan: &[usize]) {
    // Lo que queda de cada paridad al quitarle las franjas que sí están.
    let resto_p = f.p.clone().map(|mut r| {
        for (k, d) in f.datos.iter().enumerate() {
            if !faltan.contains(&k) {
                paridad::sumar(&mut r, d);
            }
        }
        r
    });
    let resto_q = f.q.clone().map(|mut r| {
        for (k, d) in f.datos.iter().enumerate() {
            if !faltan.contains(&k) {
                paridad::sumar_por(&mut r, d, orden[k]);
            }
        }
        r
    });
    match (faltan, resto_p, resto_q) {
        (&[x], Some(p), _) => f.datos[x] = p,
        (&[x], None, Some(mut q)) => {
            paridad::dividir(&mut q, orden[x]);
            f.datos[x] = q;
        }
        (&[a, b], Some(mut p), Some(mut q)) => {
            let (x, y) = if orden[a] < orden[b] { (a, b) } else { (b, a) };
            paridad::rearmar_dos(&mut p, &mut q, orden[x], orden[y]);
            f.datos[x] = q;
            f.datos[y] = p;
        }
        _ => {}
    }
}

impl<D: AparatoBloques + ?Sized> AparatoBloques for Conjunto<D> {
    fn tamano_bloque(&self) -> usize {
        self.bsec as usize * 512
    }

    fn cantidad_bloques(&self) -> u64 {
        self.geo.total / self.bsec
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano_bloque(), self.cantidad_bloques(), bloque, destino.len())?;
        let r = self.leer_datos(bloque * self.bsec, destino);
        // Una lectura puede haber sacado un miembro o corregido otro.
        let r = r.and_then(|()| self.guardar_si_hace_falta());
        r.map_err(|e| self.anotar(e))
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Err(ErrorBloques::SoloLectura);
        }
        comprobar_pedido(self.tamano_bloque(), self.cantidad_bloques(), bloque, origen.len())?;
        self.escribir_datos(bloque * self.bsec, origen).map_err(|e| self.anotar(e))
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Ok(());
        }
        let r = self.vaciar_miembros().and_then(|()| {
            if self.mapa.as_ref().is_some_and(|m| m.puestos() > BITS_ACUMULADOS) {
                self.asentar()
            } else {
                Ok(())
            }
        });
        r.map_err(|e| self.anotar(e))
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn identidad(&self) -> Option<u64> {
        // Dos armados del mismo conjunto son el mismo aparato.
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.uuid[..8]);
        Some(u64::from_le_bytes(b) | 1 << 63)
    }
}
