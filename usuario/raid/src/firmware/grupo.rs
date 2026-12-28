//! Los discos de un RAID del firmware con sus metadatos, que comparten todos los
//! volúmenes que hay en ellos. Un `Conjunto` armado de uno los escribe por aquí.
//!
//! El orden de una anotación: los datos ya están en el medio; se escribe el
//! registro de regiones sucias, se vacía, y solo entonces van los metadatos, en
//! todos los discos y con una generación más. El registro vale si su generación es
//! la de los metadatos: si otro sistema los escribió después, no vale y se
//! sincroniza entero.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

use comun::bloques::{AparatoBloques, ErrorBloques};

use super::{Formato, Metadatos, Paso, Plaza, Salud, Situacion, Volumen, comprobar_lugares, ddf, imsm, mal, promise, reconocer};
use crate::conjunto::Conjunto;
use crate::mapabits::{self, Mapa};
use crate::miembro::Miembro;
use crate::superbloque::{self as sbq, Super};
use crate::{ErrorRaid, OpcionesArmar, Version};

/// Donde empiezan los bits del registro, desde su cabecera.
const INICIO_BITS: usize = 4096;
/// Sectores que cubre cada bit (64 MiB, como mdadm en los volúmenes de Intel).
const TROZO_MAPA: u64 = 131_072;

/// Un disco de un RAID del firmware.
pub struct Disco<D: AparatoBloques + ?Sized> {
    /// Su número de serie: IMSM no dice de otro modo cuál es cada uno.
    pub serie: String,
    /// Da el aparato cada vez que se pide: una para los metadatos y una para cada
    /// volumen que lo usa.
    pub dar: Box<dyn Fn() -> Box<D>>,
}

struct Fisico<D: AparatoBloques + ?Sized> {
    disco: Disco<D>,
    ap: Box<D>,
    /// Falló: no se le escribe más.
    fuera: bool,
}

pub(crate) struct Contenedor<D: AparatoBloques + ?Sized> {
    formato: Formato,
    fisicos: Vec<Fisico<D>>,
    meta: Box<dyn Metadatos>,
    /// La situación de cada volumen armado.
    armados: Vec<Option<Situacion>>,
    ocupados: Vec<bool>,
    /// La cabecera del registro de cada volumen armado y dónde va: disco y sector.
    mapas: Vec<Option<Registro>>,
    /// Ya se hizo lo que hay que hacer una vez antes de escribir en el volumen.
    preparados: Vec<bool>,
    /// La memoria dice algo que no llegó a todos los discos.
    por_escribir: bool,
}

type Registro = ([u8; mapabits::CABECERA], Vec<(usize, u64)>);
type Falla = (usize, &'static str, ErrorBloques);

fn escribir_pasos<D: AparatoBloques + ?Sized>(ap: &mut D, pasos: &[Paso]) -> Result<(), (&'static str, ErrorBloques)> {
    for p in pasos {
        if p.aparte {
            ap.vaciar().map_err(|e| ("vaciar", e))?;
        }
        sbq::escribir_sectores(ap, p.sector, &p.bytes).map_err(|e| ("escribir los metadatos del firmware", e))?;
    }
    if pasos.is_empty() { Ok(()) } else { ap.vaciar().map_err(|e| ("vaciar", e)) }
}

impl<D: AparatoBloques + ?Sized> Contenedor<D> {
    fn volumen(&self, v: usize) -> Result<Volumen, ErrorRaid> {
        self.meta.volumenes()?.into_iter().nth(v).ok_or_else(|| ErrorRaid::Argumento(format!("no hay un volumen {}", v)))
    }

    pub fn fuera(&self, disco: usize) -> bool {
        self.fisicos.get(disco).is_none_or(|f| f.fuera)
    }

    pub fn generacion(&self, v: usize) -> u64 {
        self.meta.generacion(v)
    }

    pub fn series_de_repuesto(&self) -> Vec<String> {
        self.meta.repuestos().into_iter().filter(|&d| !self.fuera(d)).filter_map(|d| self.fisicos.get(d)).map(|f| f.disco.serie.clone()).collect()
    }

    /// Otro volumen del grupo que se perdería sin ese disco.
    pub fn otro_que_lo_necesita(&self, v: usize, disco: usize) -> Option<String> {
        let hay = self.meta.volumenes().ok()?;
        hay.iter().enumerate().filter(|(w, _)| *w != v).find_map(|(w, x)| {
            let mut faltan: Vec<bool> = match self.armados.get(w) {
                Some(Some(s)) => s.plazas.iter().map(|p| !matches!(p, Plaza::AlDia(_))).collect(),
                _ => x.vacios(),
            };
            let suya = match self.armados.get(w) {
                Some(Some(s)) => s.plazas.iter().position(|p| *p == Plaza::AlDia(disco)),
                _ => x.puestos.iter().position(|p| p.disco == Some(disco) && p.rehacer.is_none()),
            }?;
            let geo = x.geometria().ok()?;
            if !geo.recuperable(&faltan) {
                return None;
            }
            *faltan.get_mut(suya)? = true;
            (!geo.recuperable(&faltan)).then(|| x.nombre.clone())
        })
    }

    /// Anota la situación del volumen `v`, y la cabecera de su registro si tiene.
    /// Devuelve los discos que no se dejaron escribir; los demás ya la tienen.
    pub fn guardar(&mut self, v: usize, s: Situacion, mapa: Option<[u8; mapabits::CABECERA]>) -> Result<Vec<Falla>, ErrorRaid> {
        for p in &s.plazas {
            if let Plaza::Fuera(Some(d)) = p {
                if let Some(f) = self.fisicos.get_mut(*d) {
                    f.fuera = true;
                }
            }
        }
        let otros: Vec<usize> = self.rehaciendo_en_otros(v);
        let mut cambia = self.meta.anotar(v, &s, &|d| otros.contains(&d))? || self.por_escribir;
        let ensucia = s.con_diferencias();
        let sitios: Vec<(usize, u64)> = s.plazas.iter().filter_map(|p| p.disco()).filter_map(|d| Some((d, self.meta.lugar_mapa(v, d)?.0))).collect();
        if let (Some(cabecera), Some(hueco)) = (mapa, self.mapas.get_mut(v)) {
            // La primera vez el registro todavía no dice de qué generación es.
            cambia |= hueco.as_ref().is_none_or(|(_, antes)| *antes != sitios);
            *hueco = Some((cabecera, sitios));
        }
        if let Some(a) = self.armados.get_mut(v) {
            *a = Some(s);
        }
        if !cambia {
            return Ok(Vec::new());
        }
        self.por_escribir = true;
        self.meta.subir(v);
        let mut fallas: Vec<Falla> = Vec::new();
        if ensucia && !self.preparados.get(v).copied().unwrap_or(true) {
            for d in 0..self.fisicos.len() {
                let pasos = self.meta.antes(v, d);
                self.escribir_en(d, &pasos, &mut fallas);
            }
            if fallas.is_empty() {
                self.preparados[v] = true;
            }
        }
        // El registro de cada volumen lleva la generación que está por escribirse.
        for w in 0..self.mapas.len() {
            if w != v && !self.meta.generacion_comun() {
                continue;
            }
            let generacion = self.meta.generacion(w);
            let Some((cabecera, sitios)) = self.mapas[w].clone() else { continue };
            for (d, sector) in sitios {
                let bs = self.fisicos.get(d).map_or(512, |f| f.ap.tamano_bloque());
                let mut bytes = vec![0u8; bs];
                bytes[..mapabits::CABECERA].copy_from_slice(&cabecera);
                bytes[mapabits::EVENTOS..mapabits::EVENTOS + 8].copy_from_slice(&generacion.to_le_bytes());
                self.escribir_en(d, &[Paso { sector, bytes, aparte: false }], &mut fallas);
            }
        }
        for d in 0..self.fisicos.len() {
            let pasos = self.meta.pasos(v, d);
            self.escribir_en(d, &pasos, &mut fallas);
        }
        self.por_escribir = !fallas.is_empty();
        // Un disco que no es de este volumen sale aquí mismo.
        let suyos: Vec<usize> = self.armados.get(v).and_then(|a| a.as_ref()).map(|s| s.plazas.iter().filter_map(|p| p.disco()).collect()).unwrap_or_default();
        for &(d, que, causa) in &fallas {
            if !suyos.contains(&d) {
                if let Some(nombre) = self.otro_que_lo_necesita(v, d) {
                    return Err(ErrorRaid::NoArma(format!("no se pudo {} en el disco {} ({:?}) y «{}» lo necesita", que, d, causa, nombre)));
                }
                if let Some(f) = self.fisicos.get_mut(d) {
                    f.fuera = true;
                }
            }
        }
        Ok(fallas)
    }

    fn escribir_en(&mut self, d: usize, pasos: &[Paso], fallas: &mut Vec<Falla>) {
        let Some(f) = self.fisicos.get_mut(d) else { return };
        if f.fuera || pasos.is_empty() || fallas.iter().any(|x| x.0 == d) {
            return;
        }
        if let Err((que, causa)) = escribir_pasos(&mut *f.ap, pasos) {
            fallas.push((d, que, causa));
        }
    }

    fn rehaciendo_en_otros(&self, v: usize) -> Vec<usize> {
        let mut hay = Vec::new();
        let leidos = self.meta.volumenes().unwrap_or_default();
        for w in (0..self.armados.len()).filter(|w| *w != v) {
            match &self.armados[w] {
                Some(s) => hay.extend(s.plazas.iter().filter_map(|p| if let Plaza::Rehaciendo(d, _) = p { Some(*d) } else { None })),
                None => hay.extend(leidos.get(w).iter().flat_map(|x| &x.puestos).filter(|p| p.rehacer.is_some()).filter_map(|p| p.disco)),
            }
        }
        hay
    }

    /// Un disco para el lugar vacío de un volumen: cuál, su aparato y desde dónde.
    pub fn tomar_repuesto(&self, v: usize, dev: u64) -> Option<(usize, Box<D>, u64)> {
        let sirve = |d: usize| self.fisicos.get(d).is_some_and(|f| !f.fuera && !f.ap.solo_lectura());
        let (d, desde) = self.meta.repuesto(v, dev, &sirve)?;
        let f = self.fisicos.get(d)?;
        Some((d, (f.disco.dar)(), desde))
    }

    /// Dónde lleva el disco el registro del volumen; 0 si no lo lleva.
    pub fn sector_mapa(&self, v: usize, disco: usize) -> u64 {
        self.meta.lugar_mapa(v, disco).map_or(0, |l| l.0)
    }

    /// Suma un disco como repuesto. Lo que tuviera se pierde.
    pub fn agregar(&mut self, disco: Disco<D>) -> Result<(), ErrorRaid> {
        let mut ap = (disco.dar)();
        let n = self.fisicos.len();
        sbq::comprobar_aparato(&*ap, n)?;
        let bs = self.fisicos.first().map_or(512, |f| f.ap.tamano_bloque());
        if ap.solo_lectura() || ap.tamano_bloque() != bs {
            return Err(ErrorRaid::Argumento(format!("el disco es de solo lectura o su bloque no es de {} bytes, como los del grupo", bs)));
        }
        let pasos = self.meta.agregar(n, &disco.serie, sbq::sectores(&*ap))?;
        let escrito = escribir_pasos(&mut *ap, &pasos);
        self.por_escribir = true;
        self.fisicos.push(Fisico { disco, ap, fuera: escrito.is_err() });
        escrito.map_err(|(operacion, causa)| ErrorRaid::Miembro { miembro: n, sector: 0, operacion, causa })
    }
}

/// El grupo de un conjunto armado y qué volumen es de él.
pub(crate) struct Externo<D: AparatoBloques + ?Sized> {
    pub grupo: Rc<RefCell<Contenedor<D>>>,
    pub v: usize,
}

impl<D: AparatoBloques + ?Sized> Drop for Externo<D> {
    fn drop(&mut self) {
        if let Ok(mut g) = self.grupo.try_borrow_mut() {
            let v = self.v;
            if let Some(o) = g.ocupados.get_mut(v) {
                *o = false;
            }
            if let Some(a) = g.armados.get_mut(v) {
                *a = None;
            }
            if let Some(m) = g.mapas.get_mut(v) {
                *m = None;
            }
        }
    }
}

/// Los discos de un RAID del firmware. Van todos los que se tengan, en cualquier
/// orden: con uno de menos, sus volúmenes salen incompletos.
pub struct Grupo<D: AparatoBloques + ?Sized>(Rc<RefCell<Contenedor<D>>>);

impl<D: AparatoBloques + ?Sized> Clone for Grupo<D> {
    fn clone(&self) -> Self {
        Grupo(self.0.clone())
    }
}

impl<D: AparatoBloques + ?Sized> Grupo<D> {
    pub(crate) fn de(externo: &Externo<D>) -> Self {
        Grupo(externo.grupo.clone())
    }

    /// Lee los metadatos de los discos. No escribe nada.
    pub fn abrir(discos: Vec<Disco<D>>) -> Result<Self, ErrorRaid> {
        let mut fisicos: Vec<Fisico<D>> = discos
            .into_iter()
            .map(|disco| {
                let ap = (disco.dar)();
                Fisico { disco, ap, fuera: false }
            })
            .collect();
        let mut formato = None;
        for (i, f) in fisicos.iter_mut().enumerate() {
            sbq::comprobar_aparato(&*f.ap, i)?;
            match (reconocer(&mut *f.ap)?, formato) {
                (None, _) => return Err(mal(i, String::from("no tiene metadatos de RAID por firmware"))),
                (Some(x), None) => formato = Some(x),
                (Some(x), Some(antes)) if x != antes => return Err(ErrorRaid::NoArma(format!("hay discos de {:?} y de {:?}", antes, x))),
                _ => {}
            }
        }
        let formato = formato.ok_or_else(|| ErrorRaid::NoArma(String::from("no se dio ningún disco")))?;
        let mut leer: Vec<(&str, &mut D)> = fisicos.iter_mut().map(|f| (f.disco.serie.as_str(), &mut *f.ap)).collect();
        let meta: Box<dyn Metadatos> = match formato {
            Formato::Imsm => Box::new(imsm::Imsm::abrir(&mut leer)?),
            Formato::Ddf => Box::new(ddf::Ddf::abrir(&mut leer)?),
            Formato::Promise => Box::new(promise::Promise::abrir(&mut leer)?),
        };
        drop(leer);
        let hay = meta.volumenes()?;
        let totales: Vec<u64> = fisicos.iter().map(|f| sbq::sectores(&*f.ap)).collect();
        comprobar_lugares(&totales, &hay)?;
        let n = hay.len();
        Ok(Grupo(Rc::new(RefCell::new(Contenedor {
            formato,
            fisicos,
            meta,
            armados: (0..n).map(|_| None).collect(),
            ocupados: vec![false; n],
            mapas: (0..n).map(|_| None).collect(),
            preparados: vec![false; n],
            por_escribir: false,
        }))))
    }

    pub fn formato(&self) -> Formato {
        self.0.borrow().formato
    }

    /// Los volúmenes que hay, como dicen los metadatos ahora mismo.
    pub fn volumenes(&self) -> Result<Vec<Volumen>, ErrorRaid> {
        self.0.borrow().meta.volumenes()
    }

    /// Si el volumen está armado.
    pub fn armado(&self, v: usize) -> bool {
        self.0.borrow().ocupados.get(v).copied().unwrap_or(false)
    }

    /// Las series de los discos de repuesto.
    pub fn repuestos(&self) -> Vec<String> {
        self.0.borrow().series_de_repuesto()
    }

    /// Si los dos son el mismo grupo.
    pub fn es(&self, otro: &Self) -> bool {
        Rc::ptr_eq(&self.0, &otro.0)
    }

    /// Arma el volumen número `v`. No escribe nada: los metadatos cambian con la
    /// primera escritura o al empezar a sincronizar o rehacer.
    pub fn armar(&self, v: usize, opciones: &OpcionesArmar) -> Result<Conjunto<D>, ErrorRaid> {
        let vol = self.0.borrow().volumen(v)?;
        if self.armado(v) {
            return Err(ErrorRaid::Argumento(format!("«{}» ya está armado", vol.nombre)));
        }
        let lugares = u32::try_from(vol.puestos.len()).unwrap_or(u32::MAX);
        let mut geo = vol.geometria().map_err(ErrorRaid::NoArma)?;
        if vol.sectores == 0 || vol.sectores > geo.total {
            return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} sectores y en sus discos caben {}", vol.nombre, vol.sectores, geo.total)));
        }
        geo.total = vol.sectores;

        let redundante = vol.nivel.redundante();
        let g = self.0.borrow();
        let mut solo_lectura = opciones.solo_lectura || vol.solo_lectura.is_some();
        for p in &vol.puestos {
            let Some(f) = p.disco.and_then(|d| g.fisicos.get(d)) else { continue };
            solo_lectura |= f.ap.solo_lectura() || (!p.malos.is_empty() && g.meta.tope_malos(v) == 0);
        }
        // Un disco a medio rehacer solo sirve si se va a seguir rehaciendo.
        let entra = |p: &super::Puesto| p.disco.is_some() && (p.rehacer.is_none() || (redundante && !solo_lectura));
        let faltan: Vec<u32> = (0..lugares).filter(|&l| vol.puestos.get(l as usize).is_none_or(|p| !entra(p))).collect();
        let vacios = vol.vacios();
        if !geo.recuperable(&vacios) {
            let causas: String = vol.puestos.iter().enumerate().filter(|(_, p)| !p.falta.is_empty()).map(|(l, p)| format!("; lugar {}: {}", l, p.falta)).collect();
            return Err(ErrorRaid::NoArma(format!("los discos que hay no alcanzan para leer «{}»{}", vol.nombre, causas)));
        }
        if !faltan.is_empty() && !opciones.degradado {
            return Err(ErrorRaid::Degradado { faltan });
        }
        if vol.sucio && geo.hay_hueco(&vacios) && !opciones.forzar_sucio {
            let faltan = (0..lugares).filter(|&l| vacios.get(l as usize).copied().unwrap_or(true)).collect();
            return Err(ErrorRaid::SucioDegradado { faltan });
        }

        let bs = vol.puestos.iter().filter_map(|p| p.disco).filter_map(|d| g.fisicos.get(d)).map(|f| f.ap.tamano_bloque()).max().unwrap_or(512);
        let bsec = bs as u64 / 512;
        if vol.puestos.iter().any(|p| p.disco.is_some() && p.desde % bsec != 0) || (geo.trozo != 0 && geo.trozo % bsec != 0) {
            return Err(ErrorRaid::NoArma(format!("«{}» no está alineado a los bloques de {} bytes de sus discos", vol.nombre, bs)));
        }
        let mut miembros = Vec::new();
        for (l, p) in vol.puestos.iter().enumerate().filter(|(_, p)| entra(p)) {
            let Some((disco, f)) = p.disco.and_then(|d| Some((d, g.fisicos.get(d)?))) else { continue };
            let mut m = miembro((f.disco.dar)(), disco, l as u32, p.desde, p.sectores, &vol.nombre, geo.trozo);
            m.hasta = p.rehacer.map(|h| h.min(geo.dev) / bsec * bsec);
            m.malos = p.malos.clone();
            m.malos_tope = g.meta.tope_malos(v);
            // Con copias que pueden no coincidir se lee siempre de la misma.
            m.sb.0[sbq::BANDERAS] = u8::from(vol.sucio && !miembros.is_empty());
            miembros.push(Some(m));
        }
        let eventos = g.meta.generacion(v);
        drop(g);
        self.0.borrow_mut().ocupados[v] = true;
        let mut c = Conjunto {
            miembros,
            tamano: geo.dev,
            geo,
            uuid: vol.uuid,
            eventos,
            bsec,
            solo_lectura,
            externo: Some(Externo { grupo: self.0.clone(), v }),
            sucio: false,
            pendiente: (vol.sucio && redundante).then_some(0),
            mapa: None,
            por_sincronizar: None,
            comprobacion: None,
            meta_pendiente: false,
            sin_guardar: 0,
            avisos: Vec::new(),
            ultimo_error: None,
        };
        for (l, p) in vol.puestos.iter().enumerate().filter(|(_, p)| !p.falta.is_empty()) {
            c.avisar(format!("lugar {}: {}", l, p.falta));
        }
        if let Some(causa) = vol.solo_lectura.filter(|_| !opciones.solo_lectura) {
            c.avisar(format!("de solo lectura: {}", causa));
        }
        if redundante && !solo_lectura {
            self.poner_registro(&mut c, v)?;
        }
        Ok(c)
    }

    /// Le da a un conjunto recién armado su registro de regiones sucias: el que hay
    /// en los discos si vale, o uno nuevo. Sin sitio para él, todo se sincroniza.
    fn poner_registro(&self, c: &mut Conjunto<D>, v: usize) -> Result<(), ErrorRaid> {
        let g = self.0.borrow();
        let mut area = u64::MAX;
        for m in c.miembros.iter_mut().flatten() {
            if let Some((sector, largo)) = g.meta.lugar_mapa(v, m.numero as usize) {
                m.super_sector = sector;
                area = area.min(largo);
            }
        }
        if area == u64::MAX {
            c.avisar(String::from("no hay sitio para el registro de regiones sucias: tras un corte se sincronizará entero"));
            return Ok(());
        }
        let espacio = c.geo.espacio_sinc();
        let mut uuid = c.uuid;
        let mut mapa: Option<Mapa> = None;
        for m in c.miembros.iter_mut().flatten().filter(|m| m.super_sector != 0 && m.al_dia()) {
            let mut primera = vec![0u8; INICIO_BITS];
            if sbq::leer_sectores(&mut *m.ap, m.super_sector, &mut primera).is_err() {
                continue;
            }
            let mut suyo = c.uuid;
            if g.meta.mapa_del_formato(v) {
                suyo.copy_from_slice(&primera[8..24]);
            }
            let Some(mut leido) = Mapa::interpretar_en(INICIO_BITS, &primera, &suyo, espacio, 0, area) else { continue };
            uuid = suyo;
            if leido.eventos() != g.meta.generacion(v) {
                continue;
            }
            let mut imagen = vec![0u8; leido.largo().next_multiple_of(m.ap.tamano_bloque())];
            if sbq::leer_sectores(&mut *m.ap, m.super_sector, &mut imagen).is_err() {
                continue;
            }
            match &mut mapa {
                None => {
                    leido.sumar(&imagen);
                    mapa = Some(leido);
                }
                Some(junto) if junto.trozo == leido.trozo => junto.sumar(&imagen),
                Some(_) => {}
            }
        }
        let mapa = match mapa {
            Some(m) => m,
            None => {
                let mut trozo = TROZO_MAPA;
                while espacio.div_ceil(trozo) > mapabits::caben_en(INICIO_BITS, area) {
                    trozo = trozo.checked_mul(2).filter(|t| *t <= u64::from(u32::MAX / 512)).ok_or_else(|| ErrorRaid::NoSoportado(String::from("un volumen tan grande para su registro")))?;
                }
                let mut m = Mapa::nuevo_en(INICIO_BITS, uuid, espacio, trozo, 0, area);
                if c.pendiente.is_some() {
                    m.marcar(0, espacio);
                }
                m
            }
        };
        c.por_sincronizar = c.pendiente.and(Some(mapa.clone()));
        c.mapa = Some(mapa);
        Ok(())
    }
}

/// El disco número `disco` como miembro de un volumen.
pub(crate) fn miembro<D: AparatoBloques + ?Sized>(ap: Box<D>, disco: usize, lugar: u32, desde: u64, sectores: u64, nombre: &str, trozo: u64) -> Miembro<D> {
    let mut sb = Super::vacio();
    for (a, b) in sb.0[sbq::NOMBRE..sbq::NOMBRE + 32].iter_mut().zip(nombre.bytes()) {
        *a = b;
    }
    sb.poner32(sbq::TROZO, trozo as u32);
    Miembro {
        ap,
        sb,
        version: Version::V1_0,
        numero: disco as u32,
        lugar: Some(lugar),
        hasta: None,
        fallido: None,
        super_sector: 0,
        datos_desde: desde,
        datos_sectores: sectores,
        malos: Vec::new(),
        malos_tope: 0,
        malos_sucios: false,
        corregidas: 0,
    }
}

/// Cómo queda un volumen al que le faltan esos lugares.
pub(crate) fn salud(geo: &crate::geometria::Geometria, faltan: &[bool]) -> Salud {
    if !faltan.contains(&true) {
        Salud::Entera
    } else if geo.recuperable(faltan) {
        Salud::Degradada
    } else {
        Salud::Perdida
    }
}
