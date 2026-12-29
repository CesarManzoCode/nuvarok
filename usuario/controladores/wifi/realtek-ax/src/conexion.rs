//! La red propia del chip: la interfaz (estación o punto de acceso), las
//! estaciones con su MACID, sus claves y sus acuerdos de agregación, la baliza
//! y el ahorro. De lo que pide el servicio a las órdenes del firmware.
//!
//! Con un punto MLD de dos enlaces (8922A), cada enlace va en su banda base,
//! con su MAC, su puerto y su MACID (el 0 el de la asociación y el 1 el otro);
//! las claves de pareja son de los dos y las de grupo las lleva el servicio.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{
    AccionBa, Ahorro, Baliza, Banda, CabeceraClave, Cifrado, Clave, Edca, Enlace, EnlaceEstacion, Envio, ErrorTx,
    Estacion, EstadoEstacion, Interfaz, Mac, Modo, UsoClave,
};

use crate::capacidades::{Cadenas, ESTACIONES, relleno_de, tasas_para};
use crate::chip::Chip;
use crate::descriptor::Sellado;
use crate::envio::Destino;
use crate::haz;
use crate::puerto::{self, Puerto};
use crate::red::{
    Asociada, CAMBIAR, CLIENTE_DEL_PUNTO, CREAR, Direcciones, Firmware, Mld, PAPEL_ESTACION, PAPEL_PUNTO,
    PROPIO_CLIENTE, PROPIO_PUNTO, Papel, QUITAR, RED_INFRAESTRUCTURA, RED_NINGUNA, RED_PUNTO, RESTAURAR,
};

/// Entradas de la memoria de claves y de la de acuerdos de estos chips.
const CLAVES: usize = 128;
const ACUERDOS: usize = 2;
/// Los números de las tramas que el firmware manda solo.
const PSPOLL: u8 = 0;
const NULA: u8 = 1;
const NULA_QOS: u8 = 2;
/// Las del segundo enlace van detrás de las del primero.
const TRAMAS: u8 = 3;
/// El MACID del segundo enlace.
const MACID_SEGUNDO: u8 = 1;

/// Una clave puesta en el chip.
#[derive(Clone, Copy)]
struct Puesta {
    /// La estación de la que es, o ninguna si es de grupo.
    estacion: Option<u16>,
    indice: u8,
    entrada: u8,
    tipo: u8,
    /// Entradas que ocupa (dos las de 256 bits).
    largo: u8,
    /// Hueco que ocupa en la entrada de direcciones.
    hueco: u8,
}

struct Otra {
    e: Estacion,
    macid: u8,
    estado: EstadoEstacion,
    /// Por TID: (tramas por agregado menos una, densidad) al enviar.
    agregar: [Option<(u8, u8)>; 8],
    /// La señal suavizada con la que se la oye, en octavos de dBm.
    senal: Option<i16>,
}

/// El enlace que va en la segunda banda base.
struct Segundo {
    enlace: Enlace,
    puerto: Option<Puerto>,
    /// Si está puesto en el firmware.
    activo: bool,
    /// Si ya tiene guardadas sus tramas del ahorro, y qué entradas de acuerdos
    /// suyas están puestas.
    tramas_guardadas: bool,
    acuerdos: [bool; ACUERDOS],
}

#[derive(Default)]
pub struct Conexion {
    /// Qué enlace va en cada banda base.
    ligados: [Option<u8>; 2],
    segundo: Option<Segundo>,
    interfaz: Option<Interfaz>,
    enlace: Option<Enlace>,
    puerto: Option<Puerto>,
    estaciones: Vec<Otra>,
    claves: Vec<Puesta>,
    /// (MACID, TID) que ocupa cada entrada de acuerdos.
    acuerdos: [Option<(u8, u8)>; ACUERDOS],
    baliza: Option<Baliza>,
    /// Los AID con tramas guardadas (0: las de grupo).
    pendientes: Vec<u16>,
    ahorro: Ahorro,
    dormido: bool,
    /// El reparto con el Bluetooth pide no entrar al ahorro.
    pub sin_dormir: bool,
    /// Tramas enviadas desde la última revisión.
    actividad: u32,
    tramas_guardadas: bool,
}

/// Lo que hace falta del chip y del canal para cada operación.
#[derive(Clone, Copy)]
pub struct Medio {
    pub cadenas: Cadenas,
    pub banda: Banda,
    /// 0: 20 MHz, 1: 40, 2: 80, 3: 160.
    pub ancho: u8,
    /// Con arranque seguro las tablas de envío las lleva el chip.
    pub seguro: bool,
    pub por_usb: bool,
    /// La banda y el ancho de la segunda banda base, si está en uso.
    pub segundo: Option<(Banda, u8)>,
}

impl Medio {
    fn tasa_baja(&self) -> u16 {
        // CCK de 1 Mbit/s en 2,4 GHz; OFDM de 6 en las demás.
        if self.banda == Banda::G2 { 0 } else { 4 }
    }
}

/// Lo que la estación dice de sí en el enlace `id` (o en el único que trae).
fn en_enlace(e: &Estacion, id: Option<u8>) -> Option<&EnlaceEstacion> {
    e.enlaces.iter().find(|x| Some(x.enlace) == id).or_else(|| e.enlaces.first())
}

/// 0 hasta 802.11ac, 1 802.11ax y 2 802.11be.
fn generacion_de(e: &Estacion) -> u8 {
    e.enlaces.first().map_or(0, |x| if x.eht.is_some() { 2 } else { u8::from(x.he.is_some()) })
}

fn ausente() -> Fallo {
    Fallo::nuevo(Causa::Argumento, "esa interfaz no está puesta")
}

/// El elemento TIM con los AID que tienen tramas guardadas, entre la cabeza y la
/// cola de la baliza.
fn baliza_entera(b: &Baliza, pendientes: &[u16]) -> (Vec<u8>, usize) {
    let grupo = pendientes.contains(&0);
    let aids = pendientes.iter().copied().filter(|&a| a != 0 && a < 2008);
    let menor = aids.clone().min().map_or(0, |a| usize::from(a / 8) & !1);
    let mayor = aids.clone().max().map_or(0, |a| usize::from(a / 8));
    let mut mapa = alloc::vec![0u8; mayor.saturating_sub(menor) + 1];
    for a in aids {
        if let Some(octeto) = mapa.get_mut(usize::from(a / 8) - menor) {
            *octeto |= 1 << (a % 8);
        }
    }
    let mut t = b.cabeza.clone();
    let tim = t.len();
    t.extend_from_slice(&[5, (mapa.len() + 3) as u8, 0, b.dtim.max(1), menor as u8 | u8::from(grupo)]);
    t.extend_from_slice(&mapa);
    t.extend_from_slice(&b.cola);
    (t, tim)
}

/// Las tramas con que el firmware avisa al punto de que el enlace de un MACID
/// duerme o despierta, guardadas desde el número `base`.
fn guardar_en(fw: &mut Firmware<'_>, base: u8, macid: u8, propia: Mac, punto: Mac, aid: u16) -> Result<(), Fallo> {
    let mut pspoll = alloc::vec![0xa4u8, 0x00];
    pspoll.extend_from_slice(&(aid | 0xc000).to_le_bytes());
    pspoll.extend_from_slice(&punto);
    pspoll.extend_from_slice(&propia);
    let de_datos = |tipo: u8, qos: bool| {
        let mut t = alloc::vec![tipo, 0x01, 0, 0];
        t.extend_from_slice(&punto);
        t.extend_from_slice(&propia);
        t.extend_from_slice(&punto);
        t.extend_from_slice(&[0, 0]);
        if qos {
            t.extend_from_slice(&[0, 0]);
        }
        t
    };
    fw.guardar_trama(base + PSPOLL, &pspoll)?;
    fw.guardar_trama(base + NULA, &de_datos(0x48, false))?;
    fw.guardar_trama(base + NULA_QOS, &de_datos(0xc8, true))?;
    fw.tramas_de(macid, base + PSPOLL, base + NULA, base + NULA_QOS)
}

impl Conexion {
    pub fn interfaz(&self) -> Option<Interfaz> {
        self.interfaz
    }

    fn multienlace(&self) -> bool {
        self.interfaz.is_some_and(|i| i.multienlace && i.modo == Modo::Estacion)
    }

    /// Anota en qué banda base va un enlace, o que ya no va en ninguna.
    pub fn ligar(&mut self, enlace: u8, banda: Option<u8>) {
        for l in &mut self.ligados {
            if *l == Some(enlace) {
                *l = None;
            }
        }
        if let Some(l) = banda.and_then(|b| self.ligados.get_mut(usize::from(b))) {
            *l = Some(enlace);
        }
        // Lo que se guardó del segundo se olvida al soltarlo.
        if self.ligados[1].is_none() && !self.segundo_activo() {
            self.segundo = None;
        }
    }

    /// El enlace que va en una banda base.
    pub fn enlace_de(&self, banda: u8) -> Option<u8> {
        self.ligados.get(usize::from(banda)).copied().flatten()
    }

    fn banda_del_enlace(&self, enlace: u8) -> u8 {
        u8::from(self.multienlace() && self.ligados[1] == Some(enlace))
    }

    pub fn segundo_activo(&self) -> bool {
        self.segundo.as_ref().is_some_and(|x| x.activo)
    }

    /// Las cadenas de cada enlace: con los dos en marcha, una.
    fn cadenas_de(&self, m: &Medio) -> Cadenas {
        if self.segundo_activo() { Cadenas { tx: 1, rx: 1 } } else { m.cadenas }
    }

    /// Las direcciones de MLD (la propia y la del punto) con las que el chip
    /// traduce las de cada enlace.
    fn direcciones_mld(&self) -> Option<(Mac, Mac)> {
        let interfaz = self.interfaz.filter(|_| self.multienlace())?;
        Some((interfaz.mac, self.estaciones.first()?.e.mac))
    }

    /// Lo puesto se perdió: el chip se apagó.
    pub fn olvidar(&mut self) {
        *self = Conexion::default();
    }

    fn modo(&self) -> Option<Modo> {
        self.interfaz.map(|i| i.modo)
    }

    fn unida(&self) -> bool {
        self.puerto.is_some_and(|p| p.red == RED_INFRAESTRUCTURA)
    }

    fn indice(&self, id: u16) -> Result<usize, Fallo> {
        self.estaciones
            .iter()
            .position(|o| o.e.id == id)
            .ok_or_else(|| Fallo::nuevo(Causa::Argumento, "esa estación no está puesta"))
    }

    /// El papel del MACID de la interfaz.
    fn papel_propio(&self) -> Papel {
        let he = self.estaciones.iter().any(|o| o.e.enlaces.first().is_some_and(|e| e.he.is_some()));
        let generacion = self.estaciones.iter().map(|o| generacion_de(&o.e)).max().unwrap_or(0);
        match self.modo() {
            Some(Modo::PuntoAcceso) => {
                Papel {
                    macid: 0,
                    wifi: PAPEL_PUNTO,
                    propio: PROPIO_PUNTO,
                    red: RED_PUNTO,
                    disparo: false,
                    generacion,
                    banda: 0,
                    mld: None,
                }
            }
            _ => Papel {
                macid: 0,
                wifi: PAPEL_ESTACION,
                propio: PROPIO_CLIENTE,
                red: if self.unida() { RED_INFRAESTRUCTURA } else { RED_NINGUNA },
                disparo: self.unida() && he,
                generacion,
                banda: 0,
                mld: self.multienlace().then(|| Mld { principal: 0, enlace: self.ligados[0].unwrap_or(0) }),
            },
        }
    }

    fn papel_de(macid: u8) -> Papel {
        Papel {
            macid,
            wifi: PAPEL_PUNTO,
            propio: CLIENTE_DEL_PUNTO,
            red: RED_PUNTO,
            disparo: false,
            generacion: 0,
            banda: 0,
            mld: None,
        }
    }

    /// El papel del MACID del segundo enlace.
    fn papel_segundo(&self, unido: bool) -> Papel {
        let propio = self.papel_propio();
        Papel {
            macid: MACID_SEGUNDO,
            red: if unido { RED_INFRAESTRUCTURA } else { RED_NINGUNA },
            disparo: unido && propio.disparo,
            banda: 1,
            mld: Some(Mld { principal: 0, enlace: self.ligados[1].unwrap_or(0) }),
            ..propio
        }
    }

    /// Los huecos de claves de la entrada de direcciones de `de`: la de un
    /// cliente del punto propio tiene las suyas; la de la interfaz, las de la
    /// estación propia y las de grupo.
    fn claves_de(&self, de: Option<u16>) -> [Option<(u8, u8)>; 7] {
        let mut v = [None; 7];
        let punto = self.modo() == Some(Modo::PuntoAcceso);
        for c in &self.claves {
            let va = match de {
                Some(id) => c.estacion == Some(id),
                None => !punto || c.estacion.is_none(),
            };
            if !va {
                continue;
            }
            if let Some(h) = v.get_mut(usize::from(c.hueco)) {
                *h = Some((c.entrada, c.indice));
            }
        }
        v
    }

    /// Manda la entrada de direcciones de la interfaz (`de` = ninguno) o la de
    /// un cliente del punto propio.
    fn direcciones(&self, fw: &mut Firmware<'_>, de: Option<u16>, valida: bool) -> Result<(), Fallo> {
        let Some(interfaz) = self.interfaz else { return Ok(()) };
        // Entre MLD la del MACID de la interfaz es la de su enlace.
        let propia = match &self.enlace {
            Some(e) if self.multienlace() && e.mac != [0; 6] => e.mac,
            _ => interfaz.mac,
        };
        let color = self.enlace.as_ref().map_or(0, |e| e.color);
        let punto = interfaz.modo == Modo::PuntoAcceso;
        let bssid: Mac = if punto { propia } else { self.enlace.as_ref().map_or([0; 6], |e| e.bssid) };
        let (papel, indice, otra, aid) = match de {
            Some(id) => {
                let k = self.indice(id)?;
                let Some(o) = self.estaciones.get(k) else { return Ok(()) };
                (Self::papel_de(o.macid), o.macid, o.e.mac, o.e.aid)
            }
            None => {
                let aid = self.enlace.as_ref().filter(|_| self.unida()).map_or(0, |e| e.aid);
                (self.papel_propio(), 0, bssid, aid)
            }
        };
        let d = Direcciones {
            indice,
            valida,
            propia,
            otra,
            bssid,
            aid,
            color,
            claves: self.claves_de(de),
            banda: 0,
            red_indice: 0,
            mld: self.direcciones_mld().filter(|_| de.is_none()),
        };
        fw.direcciones(&papel, &d).con("poner la entrada de direcciones")
    }

    /// La entrada de direcciones del segundo enlace.
    fn direcciones_segundo(&self, fw: &mut Firmware<'_>, valida: bool) -> Result<(), Fallo> {
        let Some(s) = &self.segundo else { return Ok(()) };
        let e = &s.enlace;
        let unido = valida && self.unida();
        let d = Direcciones {
            indice: MACID_SEGUNDO,
            valida,
            propia: e.mac,
            otra: e.bssid,
            bssid: e.bssid,
            aid: if unido { e.aid } else { 0 },
            color: e.color,
            claves: self.claves_de(None),
            banda: 1,
            red_indice: 1,
            mld: self.direcciones_mld(),
        };
        fw.direcciones(&self.papel_segundo(unido), &d).con("poner la entrada de direcciones del segundo enlace")
    }

    /// Crea en el firmware un MACID nuevo con sus tablas.
    fn crear_macid(&self, fw: &mut Firmware<'_>, m: &Medio, papel: &Papel) -> Result<(), Fallo> {
        // Las de los 802.11be las lleva siempre el chip.
        if !m.seguro && !fw.par.chip.es_be() {
            puerto::limpiar_tablas(fw.r, papel.macid)?;
        }
        fw.pausar(papel.macid, false)?;
        fw.papel(papel, CREAR)?;
        fw.unir(&Papel { red: RED_NINGUNA, ..*papel }, false)
    }

    pub fn poner_interfaz(&mut self, fw: &mut Firmware<'_>, m: &Medio, interfaz: &Interfaz) -> Result<(), Fallo> {
        if let Some(actual) = self.interfaz {
            if actual.id != interfaz.id {
                return Err(Fallo::no_soportado("más de una interfaz a la vez"));
            }
            if actual == *interfaz {
                return Ok(());
            }
            self.quitar_interfaz(fw, m, interfaz.id)?;
        }
        if interfaz.multienlace && (interfaz.modo != Modo::Estacion || fw.par.chip != Chip::R8922a) {
            return Err(Fallo::no_soportado("varios enlaces en esa interfaz"));
        }
        self.interfaz = Some(*interfaz);
        if interfaz.modo == Modo::Monitor {
            return Ok(());
        }
        let papel = self.papel_propio();
        self.crear_macid(fw, m, &papel).con("crear el MACID de la interfaz")?;
        self.direcciones(fw, None, true)?;
        fw.tabla_inicial(0, m.cadenas.tx, m.por_usb, interfaz.modo == Modo::PuntoAcceso)
    }

    pub fn quitar_interfaz(&mut self, fw: &mut Firmware<'_>, m: &Medio, id: u8) -> Result<(), Fallo> {
        let Some(interfaz) = self.interfaz.filter(|i| i.id == id) else {
            return Err(ausente());
        };
        if interfaz.modo == Modo::Monitor {
            self.interfaz = None;
            return Ok(());
        }
        let ids: Vec<u16> = self.estaciones.iter().map(|o| o.e.id).collect();
        for e in ids {
            self.quitar_estacion(fw, m, e)?;
        }
        self.despertar(fw)?;
        fw.papel(&self.papel_propio(), QUITAR)?;
        self.direcciones(fw, None, false)?;
        if let Some(p) = self.puerto.take() {
            puerto::apagar(fw.r, p)?;
        }
        self.olvidar();
        Ok(())
    }

    /// Lleva el puerto a lo que dicen el enlace y el modo.
    fn poner_puerto(&mut self, fw: &mut Firmware<'_>, red: u32) -> Result<(), Fallo> {
        let e = self.enlace.as_ref();
        let nuevo = Puerto {
            be: fw.par.chip.es_be(),
            mac: 0,
            red,
            intervalo: e.map_or(100, |e| e.intervalo),
            dtim: e.map_or(1, |e| e.dtim),
            color: e.map_or(0, |e| e.color),
        };
        let anterior = self.puerto.unwrap_or(Puerto { red: RED_NINGUNA, ..nuevo });
        puerto::actualizar(fw.r, anterior, nuevo)?;
        self.puerto = Some(nuevo);
        Ok(())
    }

    fn poner_acceso(
        &self,
        fw: &mut Firmware<'_>,
        frecuencia: Banda,
        edca: &[Edca; 4],
        ranura_corta: bool,
        mac: u8,
    ) -> Result<(), Fallo> {
        let ranura: u32 = if ranura_corta || frecuencia != Banda::G2 { 9 } else { 20 };
        let sifs: u32 = if frecuencia == Banda::G2 { 10 } else { 16 };
        // De fondo, normal, video y voz a la numeración del firmware.
        for (e, cola) in edca.iter().zip([1u8, 0, 2, 3]) {
            let exponente = |cw: u16| (u32::from(cw) + 1).checked_ilog2().unwrap_or(0).min(15);
            let aifs = (u32::from(e.aifsn) * ranura + sifs).min(0xff);
            let valor = u32::from(e.txop & 0x7ff) << 16 | exponente(e.cw_max) << 12 | exponente(e.cw_min) << 8 | aifs;
            fw.acceso(mac, cola, valor)?;
        }
        Ok(())
    }

    pub fn configurar_enlace(
        &mut self,
        fw: &mut Firmware<'_>,
        m: &Medio,
        interfaz: u8,
        enlace: &Enlace,
        cambios: u32,
    ) -> Result<(), Fallo> {
        use controlador::familias::wifi::cambio;
        let Some(i) = self.interfaz.filter(|i| i.id == interfaz && i.modo != Modo::Monitor) else {
            return Err(ausente());
        };
        if !self.multienlace() && enlace.id != 0 {
            return Err(Fallo::no_soportado("varios enlaces en esta interfaz"));
        }
        if self.banda_del_enlace(enlace.id) == 1 {
            return self.configurar_segundo(fw, m, enlace, cambios);
        }
        let antes = self.enlace.replace(enlace.clone());
        let cambiado = |f: fn(&Enlace) -> (u16, u8, u8)| antes.as_ref().is_none_or(|a| f(a) != f(enlace));
        if i.modo == Modo::PuntoAcceso {
            if self.puerto.is_none() || cambiado(|e| (e.intervalo, e.dtim, e.color)) {
                self.poner_puerto(fw, RED_PUNTO)?;
                self.direcciones(fw, None, true)?;
                fw.tabla_asociada(&Asociada {
                    macid: 0,
                    es_estacion: false,
                    tasa_minima: m.tasa_baja(),
                    he: false,
                    generacion: 0,
                    aid: 0,
                    relleno: [0; 4],
                })?;
                fw.papel(&self.papel_propio(), CAMBIAR)?;
                fw.unir(&self.papel_propio(), false)?;
                self.direcciones(fw, None, true)?;
            }
        } else {
            if antes.as_ref().is_none_or(|a| a.bssid != enlace.bssid) {
                self.direcciones(fw, None, true)?;
            }
            // La red se dejó sin quitar antes la estación.
            if self.unida() && !enlace.asociado && cambios & cambio::ASOCIADO != 0 {
                self.soltar_red(fw)?;
            }
        }
        if cambios & (cambio::EDCA | cambio::ERP) != 0 {
            self.poner_acceso(fw, m.banda, &enlace.edca, enlace.ranura_corta, 0).con("poner el acceso al aire")?;
        }
        if enlace.color != 0 && (enlace.asociado || i.modo == Modo::PuntoAcceso) {
            puerto::color_bss(fw.r, fw.par.chip.es_be(), enlace.color, enlace.aid, 0)?;
        }
        Ok(())
    }

    /// Lo del segundo enlace: se guarda y, si está en marcha, se aplica.
    fn configurar_segundo(&mut self, fw: &mut Firmware<'_>, m: &Medio, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        use controlador::familias::wifi::cambio;
        match &mut self.segundo {
            Some(s) => s.enlace = enlace.clone(),
            None => {
                self.segundo = Some(Segundo {
                    enlace: enlace.clone(),
                    puerto: None,
                    activo: false,
                    tramas_guardadas: false,
                    acuerdos: [false; ACUERDOS],
                });
            }
        }
        if !self.segundo_activo() {
            return Ok(());
        }
        self.direcciones_segundo(fw, true)?;
        if let Some((frecuencia, _)) = m.segundo.filter(|_| cambios & (cambio::EDCA | cambio::ERP) != 0) {
            self.poner_acceso(fw, frecuencia, &enlace.edca, enlace.ranura_corta, 1)?;
        }
        if enlace.color != 0 {
            puerto::color_bss(fw.r, true, enlace.color, enlace.aid, 1)?;
        }
        Ok(())
    }

    /// Si con esos enlaces activos hace falta la segunda banda base.
    pub fn quiere_segundo(&self, interfaz: u8, enlaces: u16) -> Result<bool, Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz) {
            return Err(ausente());
        }
        let activo = |b: u8| self.enlace_de(b).is_some_and(|id| id < 16 && enlaces & 1 << id != 0);
        if !activo(0) {
            return Err(Fallo::no_soportado("dejar el enlace por el que se asoció"));
        }
        Ok(activo(1) && self.segundo.is_some())
    }

    /// Las tasas del enlace de la banda base `banda` de la estación `k`.
    fn pasar_tasas(&self, fw: &mut Firmware<'_>, m: &Medio, k: usize, banda: u8) -> Result<(), Fallo> {
        let Some(o) = self.estaciones.get(k) else { return Ok(()) };
        let macid = if banda == 1 { MACID_SEGUNDO } else { o.macid };
        let (frecuencia, ancho) = match m.segundo {
            Some(x) if banda == 1 => x,
            _ => (m.banda, m.ancho),
        };
        let id = if self.multienlace() { self.enlace_de(banda) } else { None };
        match en_enlace(&o.e, id) {
            Some(x) => fw.tasas(&tasas_para(x, macid, frecuencia, self.cadenas_de(m), ancho)),
            None => Ok(()),
        }
    }

    /// Pone en el firmware el segundo enlace, con la radio ya repartida entre
    /// las dos bandas base.
    pub fn encender_segundo(&mut self, fw: &mut Firmware<'_>, m: &Medio) -> Result<(), Fallo> {
        if self.interfaz.is_none() {
            return Err(ausente());
        }
        let Some((frecuencia, _)) = m.segundo else {
            return Err(Fallo::nuevo(Causa::Argumento, "la segunda banda base no tiene canal"));
        };
        let Some(e) = self.estaciones.first().filter(|o| o.estado >= EstadoEstacion::Asociada).map(|o| o.e.clone()) else {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay un punto asociado"));
        };
        let id = self.enlace_de(1);
        let Some(x) = e.enlaces.iter().find(|x| Some(x.enlace) == id) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el punto no trae el segundo enlace"));
        };
        let Some(s) = &mut self.segundo else { return Err(ausente()) };
        s.activo = true;
        let enlace = s.enlace.clone();
        fw.dos_bandas(true).con("avisar de la segunda banda")?;
        fw.abrir_banda(1, true).con("abrir la segunda banda")?;
        let nuevo = Puerto {
            be: true,
            mac: 1,
            red: RED_INFRAESTRUCTURA,
            intervalo: enlace.intervalo,
            dtim: enlace.dtim,
            color: enlace.color,
        };
        puerto::actualizar(fw.r, Puerto { red: RED_NINGUNA, ..nuevo }, nuevo)?;
        if let Some(s) = &mut self.segundo {
            s.puerto = Some(nuevo);
        }
        self.crear_macid(fw, m, &self.papel_segundo(false)).con("crear el MACID del segundo enlace")?;
        self.direcciones_segundo(fw, true)?;
        fw.tabla_inicial(MACID_SEGUNDO, 1, m.por_usb, false)?;
        let generacion = generacion_de(&e);
        fw.tabla_asociada(&Asociada {
            macid: MACID_SEGUNDO,
            es_estacion: true,
            tasa_minima: if frecuencia == Banda::G2 { 0 } else { 4 },
            he: x.he.is_some(),
            generacion,
            aid: enlace.aid,
            relleno: relleno_de(x, Cadenas { tx: 1, rx: 1 }),
        })?;
        fw.unir(&self.papel_segundo(true), true)?;
        self.direcciones_segundo(fw, true)?;
        self.pasar_tasas(fw, m, 0, 1).con("pasar las tasas del segundo enlace")?;
        // El primero se queda con una sola cadena.
        self.pasar_tasas(fw, m, 0, 0)?;
        haz::asociar(fw.r, true, 1, x)?;
        puerto::disparo_eht(fw.r, generacion == 1, 1)?;
        if enlace.color != 0 {
            puerto::color_bss(fw.r, true, enlace.color, enlace.aid, 1)?;
        }
        self.poner_acceso(fw, frecuencia, &enlace.edca, enlace.ranura_corta, 1)?;
        self.guardar_tramas_del_segundo(fw, &enlace)?;
        fw.declarar_enlace(MACID_SEGUNDO, true)?;
        fw.seguir_envios(0xffff)
    }

    fn guardar_tramas_del_segundo(&mut self, fw: &mut Firmware<'_>, e: &Enlace) -> Result<(), Fallo> {
        guardar_en(fw, TRAMAS, MACID_SEGUNDO, e.mac, e.bssid, e.aid).con("guardar las tramas del ahorro")?;
        if let Some(s) = &mut self.segundo {
            s.tramas_guardadas = true;
        }
        Ok(())
    }

    /// Quita del firmware el segundo enlace; el primero sigue.
    pub fn apagar_segundo(&mut self, fw: &mut Firmware<'_>, m: &Medio) -> Result<(), Fallo> {
        if !self.segundo_activo() {
            return Ok(());
        }
        self.despertar(fw)?;
        let papel = self.papel_segundo(false);
        let Some(s) = &mut self.segundo else { return Ok(()) };
        s.activo = false;
        let (puerto, tramas, acuerdos) =
            (s.puerto.take(), core::mem::take(&mut s.tramas_guardadas), core::mem::take(&mut s.acuerdos));
        fw.declarar_enlace(MACID_SEGUNDO, false)?;
        fw.seguir_envios(0)?;
        for (i, puesto) in acuerdos.into_iter().enumerate() {
            if puesto {
                fw.acuerdo(MACID_SEGUNDO, (ACUERDOS + i) as u8, None, true)?;
            }
        }
        fw.tabla_asociada(&Asociada {
            macid: MACID_SEGUNDO,
            es_estacion: true,
            tasa_minima: 0,
            he: false,
            generacion: 0,
            aid: 0,
            relleno: [0; 4],
        })?;
        fw.unir(&papel, false)?;
        self.direcciones_segundo(fw, false)?;
        fw.papel(&papel, QUITAR)?;
        if let Some(p) = puerto {
            puerto::apagar(fw.r, p)?;
        }
        if tramas {
            for n in [PSPOLL, NULA, NULA_QOS] {
                fw.olvidar_trama(TRAMAS + n)?;
            }
        }
        haz::soltar(fw.r, true, 1);
        fw.abrir_banda(1, false)?;
        fw.dos_bandas(false)?;
        // El primero recupera sus dos cadenas.
        if self.estaciones.first().is_some_and(|o| o.estado >= EstadoEstacion::Asociada) {
            self.pasar_tasas(fw, m, 0, 0)?;
        }
        Ok(())
    }

    /// La trama con la que se dice al punto que el segundo enlace está
    /// despierto, y a qué estación y enlace va.
    pub fn aviso_del_segundo(&self) -> Option<(Vec<u8>, u16, u8, u8)> {
        let s = self.segundo.as_ref().filter(|s| s.activo)?;
        let (interfaz, estacion, enlace) = (self.interfaz?.id, self.estaciones.first()?.e.id, self.enlace_de(1)?);
        // Nula hacia el punto, sin pedir ahorro.
        let mut t = alloc::vec![0x48u8, 0x01, 0, 0];
        t.extend_from_slice(&s.enlace.bssid);
        t.extend_from_slice(&s.enlace.mac);
        t.extend_from_slice(&s.enlace.bssid);
        t.extend_from_slice(&[0, 0]);
        Some((t, estacion, enlace, interfaz))
    }

    /// Si `trama` es una baliza del punto en el segundo enlace.
    pub fn es_baliza_del_segundo(&self, trama: &[u8]) -> bool {
        self.segundo.as_ref().filter(|s| s.activo).is_some_and(|s| {
            trama.first() == Some(&0x80) && trama.get(10..16).is_some_and(|de| s.enlace.bssid[..] == *de)
        })
    }

    /// Como estación, deja de estar unida.
    fn soltar_red(&mut self, fw: &mut Firmware<'_>) -> Result<(), Fallo> {
        self.despertar(fw)?;
        if self.multienlace() {
            fw.declarar_enlace(0, false)?;
        }
        haz::soltar(fw.r, fw.par.chip.es_be(), 0);
        self.poner_puerto(fw, RED_NINGUNA)?;
        fw.tabla_asociada(&Asociada {
            macid: 0,
            es_estacion: true,
            tasa_minima: 0,
            he: false,
            generacion: 0,
            aid: 0,
            relleno: [0; 4],
        })?;
        fw.unir(&self.papel_propio(), false)?;
        self.direcciones(fw, None, true)?;
        if core::mem::take(&mut self.tramas_guardadas) {
            for n in [PSPOLL, NULA, NULA_QOS] {
                fw.olvidar_trama(n)?;
            }
        }
        Ok(())
    }

    fn guardar_tramas(&mut self, fw: &mut Firmware<'_>, propia: Mac, punto: Mac, aid: u16) -> Result<(), Fallo> {
        if self.tramas_guardadas {
            return Ok(());
        }
        guardar_en(fw, 0, 0, propia, punto, aid)?;
        self.tramas_guardadas = true;
        Ok(())
    }

    /// Todo lo que el firmware aprende de una estación que quedó asociada.
    fn asociar(&mut self, fw: &mut Firmware<'_>, m: &Medio, k: usize) -> Result<(), Fallo> {
        let Some(interfaz) = self.interfaz else { return Err(ausente()) };
        let Some(o) = self.estaciones.get(k) else { return Ok(()) };
        let (id, macid, e) = (o.e.id, o.macid, o.e.clone());
        let id_enlace = if self.multienlace() { self.enlace_de(0) } else { None };
        let Some(enlace) = en_enlace(&e, id_enlace) else {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación no trae ningún enlace"));
        };
        let punto = interfaz.modo == Modo::PuntoAcceso;
        let tabla = Asociada {
            macid,
            es_estacion: !punto,
            tasa_minima: m.tasa_baja(),
            he: enlace.he.is_some(),
            generacion: generacion_de(&e),
            aid: if punto { e.aid } else { self.enlace.as_ref().map_or(0, |x| x.aid) },
            relleno: relleno_de(enlace, m.cadenas),
        };
        let tasas = tasas_para(enlace, macid, m.banda, m.cadenas, m.ancho);
        if punto {
            fw.tabla_asociada(&tabla)?;
            fw.unir(&Papel { generacion: tabla.generacion, ..Self::papel_de(macid) }, true)?;
            self.direcciones(fw, Some(id), true)?;
            haz::asociar(fw.r, fw.par.chip.es_be(), 0, enlace)?;
            return fw.tasas(&tasas).con("pasar las tasas al firmware");
        }
        self.poner_puerto(fw, RED_INFRAESTRUCTURA)?;
        fw.tabla_asociada(&tabla)?;
        fw.unir(&self.papel_propio(), true)?;
        self.direcciones(fw, None, true)?;
        fw.tasas(&tasas).con("pasar las tasas al firmware")?;
        haz::asociar(fw.r, fw.par.chip.es_be(), 0, enlace)?;
        if fw.par.chip.es_be() {
            puerto::disparo_eht(fw.r, tabla.generacion == 1, 0)?;
        }
        let (color, aid, bssid) = self.enlace.as_ref().map_or((0, 0, e.mac), |x| (x.color, x.aid, x.bssid));
        if color != 0 {
            puerto::color_bss(fw.r, fw.par.chip.es_be(), color, aid, 0)?;
        }
        let propia = match &self.enlace {
            Some(x) if self.multienlace() && x.mac != [0; 6] => x.mac,
            _ => interfaz.mac,
        };
        self.guardar_tramas(fw, propia, bssid, aid).con("guardar las tramas del ahorro")?;
        // Entre MLD el enlace entra en el reparto aunque sea el único.
        if self.multienlace() {
            fw.declarar_enlace(0, true).con("declarar el enlace")?;
        }
        Ok(())
    }

    /// Lo que hace falta para velar: una sola conexión como estación, con un
    /// solo enlace. Devuelve la dirección propia y la del punto.
    pub fn velable(&self) -> Result<(Mac, Mac), Fallo> {
        let falta = Fallo::no_soportado("despertar al equipo sin una sola conexión como estación y en un solo enlace");
        let Some(interfaz) = self.interfaz.filter(|i| i.modo == Modo::Estacion && !i.multienlace) else { return Err(falta) };
        if self.segundo_activo() || !self.estaciones.iter().any(|o| o.estado == EstadoEstacion::Autorizada) {
            return Err(falta);
        }
        let Some(enlace) = &self.enlace else { return Err(falta) };
        Ok((interfaz.mac, enlace.bssid))
    }

    /// Las claves de la entrada de direcciones propia.
    pub fn claves_puestas(&self) -> [Option<(u8, u8)>; 7] {
        self.claves_de(None)
    }

    /// Vuelve a contarle la conexión a un firmware recién cambiado.
    pub fn restaurar(&mut self, fw: &mut Firmware<'_>, m: &Medio) -> Result<(), Fallo> {
        self.velable()?;
        let k = self.estaciones.iter().position(|o| o.estado == EstadoEstacion::Autorizada).ok_or_else(ausente)?;
        fw.pausar(0, false)?;
        fw.papel(&self.papel_propio(), RESTAURAR)?;
        self.tramas_guardadas = false;
        self.asociar(fw, m, k)
    }

    fn desasociar(&mut self, fw: &mut Firmware<'_>, m: &Medio, k: usize) -> Result<(), Fallo> {
        let Some(o) = self.estaciones.get_mut(k) else { return Ok(()) };
        o.agregar = [None; 8];
        let (id, macid) = (o.e.id, o.macid);
        for i in 0..ACUERDOS {
            if self.acuerdos.get(i).is_some_and(|a| a.is_some_and(|a| a.0 == macid)) {
                fw.acuerdo(macid, i as u8, None, self.multienlace())?;
                if let Some(a) = self.acuerdos.get_mut(i) {
                    *a = None;
                }
            }
        }
        if self.modo() == Some(Modo::PuntoAcceso) {
            fw.tabla_asociada(&Asociada {
                macid,
                es_estacion: false,
                tasa_minima: m.tasa_baja(),
                he: false,
                generacion: 0,
                aid: 0,
                relleno: [0; 4],
            })?;
            fw.unir(&Papel { red: RED_NINGUNA, ..Self::papel_de(macid) }, false)?;
            self.direcciones(fw, Some(id), true)
        } else {
            self.soltar_red(fw)
        }
    }

    pub fn estacion(
        &mut self,
        fw: &mut Firmware<'_>,
        m: &Medio,
        e: &Estacion,
        estado: EstadoEstacion,
    ) -> Result<(), Fallo> {
        let Some(interfaz) = self.interfaz.filter(|i| i.id == e.interfaz && i.modo != Modo::Monitor) else {
            return Err(ausente());
        };
        if (e.multienlace || e.enlaces.len() > 1) && (!self.multienlace() || e.enlaces.len() > 2) {
            return Err(Fallo::no_soportado("varios enlaces con este chip"));
        }
        let k = match self.estaciones.iter().position(|o| o.e.id == e.id) {
            Some(k) => k,
            None => {
                let macid = if interfaz.modo == Modo::Estacion {
                    if !self.estaciones.is_empty() {
                        return Err(Fallo::no_soportado("más de un punto de acceso a la vez"));
                    }
                    0
                } else {
                    (1..=ESTACIONES)
                        .find(|m| self.estaciones.iter().all(|o| o.macid != *m))
                        .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no caben más estaciones"))?
                };
                self.estaciones.push(Otra { e: e.clone(), macid, estado: EstadoEstacion::Nueva, agregar: [None; 8], senal: None });
                let k = self.estaciones.len() - 1;
                if macid != 0 {
                    let papel = Self::papel_de(macid);
                    self.crear_macid(fw, m, &papel).con("crear el MACID de la estación")?;
                    fw.tabla_inicial(macid, m.cadenas.tx, m.por_usb, true)?;
                }
                k
            }
        };
        let Some(o) = self.estaciones.get_mut(k) else { return Ok(()) };
        let antes = o.estado;
        let cambiada = o.e != *e;
        o.e = e.clone();
        o.estado = estado;
        let asociada = |s: EstadoEstacion| s >= EstadoEstacion::Asociada;
        if asociada(estado) && !asociada(antes) {
            self.asociar(fw, m, k).con(&format!("asociar la estación {}", e.id))
        } else if asociada(estado) && cambiada {
            // Cambió lo que admite (ancho, flujos): solo se eligen otras tasas.
            self.pasar_tasas(fw, m, k, 0)?;
            if self.segundo_activo() { self.pasar_tasas(fw, m, k, 1) } else { Ok(()) }
        } else if !asociada(estado) && asociada(antes) {
            self.apagar_segundo(fw, m)?;
            self.desasociar(fw, m, k)
        } else {
            Ok(())
        }
    }

    pub fn quitar_estacion(&mut self, fw: &mut Firmware<'_>, m: &Medio, id: u16) -> Result<(), Fallo> {
        let k = self.indice(id)?;
        let Some(o) = self.estaciones.get(k) else { return Ok(()) };
        let (macid, estado) = (o.macid, o.estado);
        if self.multienlace() {
            self.apagar_segundo(fw, m)?;
        }
        self.claves.retain(|c| c.estacion != Some(id));
        let punto = self.modo() == Some(Modo::PuntoAcceso);
        if estado >= EstadoEstacion::Asociada {
            if let Some(o) = self.estaciones.get_mut(k) {
                o.estado = EstadoEstacion::Autenticada;
            }
            self.desasociar(fw, m, k)?;
        }
        if punto {
            fw.papel(&Self::papel_de(macid), QUITAR)?;
            self.direcciones(fw, Some(id), false)?;
        } else {
            self.direcciones(fw, None, true)?;
        }
        self.estaciones.remove(k);
        Ok(())
    }

    /// Un hueco libre de la memoria de claves, de una o dos entradas seguidas.
    fn entradas_libres(&self, largo: u8) -> Option<u8> {
        let ocupada = |n: usize| {
            self.claves.iter().any(|c| (usize::from(c.entrada)..usize::from(c.entrada) + usize::from(c.largo)).contains(&n))
        };
        (0..CLAVES).find(|&n| n + usize::from(largo) <= CLAVES && (n..n + usize::from(largo)).all(|i| !ocupada(i))).map(|n| n as u8)
    }

    pub fn poner_clave(&mut self, fw: &mut Firmware<'_>, c: &Clave) -> Result<UsoClave, Fallo> {
        if self.interfaz.is_none_or(|i| i.id != c.interfaz || i.modo == Modo::Monitor) {
            return Err(ausente());
        }
        let tipo: u8 = match c.cifrado {
            Cifrado::Ccmp128 => 6,
            Cifrado::Ccmp256 => 7,
            Cifrado::Gcmp128 => 8,
            Cifrado::Gcmp256 => 9,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        if c.clave.len() != c.cifrado.largo_clave() || c.indice > 3 {
            return Err(Fallo::nuevo(Causa::Argumento, "la clave no tiene la medida de su cifrado"));
        }
        let cliente = match c.estacion {
            Some(id) => {
                self.indice(id)?;
                (self.modo() == Some(Modo::PuntoAcceso)).then_some(id)
            }
            // Entre MLD el chip no descifra las de grupo, que son de cada enlace.
            None if self.multienlace() => return Err(Fallo::no_soportado("claves de grupo entre MLD en el chip")),
            None => None,
        };
        self.claves.retain(|x| x.estacion != c.estacion || x.indice != c.indice);
        // Dos huecos de pareja y tres de grupo en cada entrada de direcciones.
        let huecos = if c.estacion.is_some() { 0..2u8 } else { 2..5u8 };
        let hueco = huecos
            .into_iter()
            .find(|h| {
                !self.claves.iter().any(|x| {
                    x.hueco == *h && (self.modo() != Some(Modo::PuntoAcceso) || x.estacion == c.estacion)
                })
            })
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan huecos de clave para esa estación"))?;
        let largo: u8 = if c.clave.len() > 16 { 2 } else { 1 };
        let entrada = self
            .entradas_libres(largo)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "la memoria de claves del chip está llena"))?;
        fw.clave(entrada, tipo, &c.clave).con("guardar la clave en el chip")?;
        self.claves.push(Puesta { estacion: c.estacion, indice: c.indice, entrada, tipo, largo, hueco });
        self.direcciones(fw, cliente, true)?;
        if self.segundo_activo() {
            self.direcciones_segundo(fw, true)?;
        }
        Ok(UsoClave {
            cabecera: CabeceraClave::Equipo,
            hueco_final: false,
            michael_equipo: false,
            gestion_equipo: true,
        })
    }

    pub fn quitar_clave(
        &mut self,
        fw: &mut Firmware<'_>,
        interfaz: u8,
        estacion: Option<u16>,
        indice: u8,
    ) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz) {
            return Err(ausente());
        }
        let antes = self.claves.len();
        self.claves.retain(|c| c.estacion != estacion || c.indice != indice);
        if antes == self.claves.len() {
            return Ok(());
        }
        let cliente = estacion.filter(|&id| self.modo() == Some(Modo::PuntoAcceso) && self.indice(id).is_ok());
        self.direcciones(fw, cliente, true)?;
        if self.segundo_activo() { self.direcciones_segundo(fw, true) } else { Ok(()) }
    }

    pub fn agregacion(&mut self, fw: &mut Firmware<'_>, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let k = self.indice(estacion)?;
        let Some(o) = self.estaciones.get_mut(k) else { return Ok(0) };
        let (macid, t) = (o.macid, usize::from(tid & 7));
        let mld = self.interfaz.is_some_and(|i| i.multienlace);
        let segundo = self.segundo.as_mut().filter(|s| s.activo);
        // La separación mínima entre MPDU: en 6 GHz no hay elemento HT y la
        // dice el de HE de esa banda.
        let densidad = o
            .e
            .enlaces
            .first()
            .and_then(|e| e.ht.map(|h| (h[2] >> 2) & 7).or_else(|| e.he_6ghz.map(|v| (v & 7) as u8)))
            .unwrap_or(0);
        match que {
            AccionBa::Enviar { ventana, .. } => {
                if let Some(a) = o.agregar.get_mut(t) {
                    *a = Some(((ventana.clamp(1, 64) - 1) as u8, densidad));
                }
                fw.agregado_de(macid, ventana.clamp(1, 64))?;
                if segundo.is_some() {
                    fw.agregado_de(MACID_SEGUNDO, ventana.clamp(1, 64))?;
                }
            }
            AccionBa::DejarDeEnviar => {
                if let Some(a) = o.agregar.get_mut(t) {
                    *a = None;
                }
            }
            AccionBa::PrepararEnvio => {}
            AccionBa::RecibirDesde { secuencia, ventana, .. } => {
                // El chip contesta solo aun sin entrada fija; las fijas se dan
                // primero a los TID de más tráfico.
                let principal = |t: u8| t == 0 || t == 5;
                let libre = self
                    .acuerdos
                    .iter()
                    .position(|a| *a == Some((macid, tid)))
                    .or_else(|| self.acuerdos.iter().position(Option::is_none))
                    .or_else(|| {
                        if !principal(tid) {
                            return None;
                        }
                        self.acuerdos.iter().position(|a| a.is_some_and(|a| !principal(a.1)))
                    });
                if let Some(i) = libre {
                    fw.acuerdo(macid, i as u8, Some((tid, secuencia, ventana)), mld)?;
                    if let Some(a) = self.acuerdos.get_mut(i) {
                        *a = Some((macid, tid));
                    }
                    // El punto puede mandar por cualquiera de los dos enlaces.
                    if let Some(s) = segundo {
                        fw.acuerdo(MACID_SEGUNDO, (ACUERDOS + i) as u8, Some((tid, secuencia, ventana)), true)?;
                        if let Some(puesto) = s.acuerdos.get_mut(i) {
                            *puesto = true;
                        }
                    }
                }
            }
            AccionBa::DejarDeRecibir => {
                if let Some(i) = self.acuerdos.iter().position(|a| *a == Some((macid, tid))) {
                    fw.acuerdo(macid, i as u8, None, mld)?;
                    if let Some(a) = self.acuerdos.get_mut(i) {
                        *a = None;
                    }
                    if let Some(puesto) = segundo.and_then(|s| s.acuerdos.get_mut(i)).filter(|p| **p) {
                        *puesto = false;
                        fw.acuerdo(MACID_SEGUNDO, (ACUERDOS + i) as u8, None, true)?;
                    }
                }
            }
        }
        Ok(0)
    }

    fn mandar_baliza(&self, fw: &mut Firmware<'_>, m: &Medio) -> Result<(), Fallo> {
        let Some(b) = &self.baliza else { return Ok(()) };
        let (trama, tim) = baliza_entera(b, &self.pendientes);
        if tim < 24 || trama.len() > 2304 {
            return Err(Fallo::nuevo(Causa::Argumento, "la baliza no tiene una medida válida"));
        }
        fw.baliza(0, 0, m.tasa_baja(), tim - 24, &trama).con("pasar la baliza al firmware")
    }

    pub fn fijar_baliza(
        &mut self,
        fw: &mut Firmware<'_>,
        m: &Medio,
        interfaz: u8,
        baliza: Option<&Baliza>,
    ) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz || i.modo != Modo::PuntoAcceso) {
            return Err(ausente());
        }
        match baliza {
            Some(b) => {
                self.baliza = Some(b.clone());
                if self.puerto.is_none() {
                    self.poner_puerto(fw, RED_PUNTO)?;
                }
                self.mandar_baliza(fw, m)
            }
            None => {
                self.baliza = None;
                self.pendientes.clear();
                match self.puerto.take() {
                    Some(p) => puerto::apagar(fw.r, p),
                    None => Ok(()),
                }
            }
        }
    }

    pub fn fijar_tim(&mut self, fw: &mut Firmware<'_>, m: &Medio, aid: u16, hay: bool) -> Result<(), Fallo> {
        if self.pendientes.contains(&aid) == hay {
            return Ok(());
        }
        if hay {
            self.pendientes.push(aid);
        } else {
            self.pendientes.retain(|&a| a != aid);
        }
        self.mandar_baliza(fw, m)
    }

    pub fn ahorro(&mut self, fw: &mut Firmware<'_>, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != interfaz) {
            return Err(ausente());
        }
        self.ahorro = *como;
        if como.activo { Ok(()) } else { self.despertar(fw) }
    }

    /// Sale del ahorro si estaba en él.
    pub fn despertar(&mut self, fw: &mut Firmware<'_>) -> Result<(), Fallo> {
        if !core::mem::take(&mut self.dormido) {
            return Ok(());
        }
        fw.ahorro(0, false).con("salir del ahorro")?;
        if self.segundo_activo() {
            fw.ahorro(MACID_SEGUNDO, false).con("salir del ahorro en el segundo enlace")?;
        }
        Ok(())
    }

    /// El color del BSS de la red propia.
    pub fn color(&self) -> u8 {
        self.enlace.as_ref().map_or(0, |e| e.color)
    }

    pub fn dormido(&self) -> bool {
        self.dormido
    }

    /// La red propia como la necesita el reparto con el Bluetooth: si es un
    /// punto, si ya hay alguien autorizado, si se está asociando y cuántos.
    pub fn resumen(&self) -> Option<(bool, bool, bool, u8)> {
        let punto = match self.modo()? {
            Modo::Estacion => false,
            Modo::PuntoAcceso => true,
            Modo::Monitor => return None,
        };
        let autorizadas = self.estaciones.iter().filter(|o| o.estado == EstadoEstacion::Autorizada).count();
        let asocia = !punto && autorizadas == 0 && !self.estaciones.is_empty();
        Some((punto, autorizadas > 0, asocia, autorizadas.min(255) as u8))
    }

    /// Cada segundo: si se pidió ahorro y la estación unida no envió nada, el
    /// chip pasa a dormir entre balizas.
    /// Anota la señal de una trama recibida de una estación propia.
    pub fn oido(&mut self, trama: &[u8], senal: i8) {
        let Some(de) = trama.get(10..16) else { return };
        if senal == 0 {
            return;
        }
        let suya = |o: &&mut Otra| o.e.mac[..] == *de || o.e.enlaces.iter().any(|x| x.mac[..] == *de);
        if let Some(o) = self.estaciones.iter_mut().find(suya) {
            let nueva = i16::from(senal) * 8;
            o.senal = Some(o.senal.map_or(nueva, |v| v.saturating_add((nueva - v) / 8)));
        }
    }

    /// La señal más débil entre las estaciones autorizadas, en dBm.
    pub fn mas_debil(&self) -> Option<i8> {
        let autorizadas = self.estaciones.iter().filter(|o| o.estado == EstadoEstacion::Autorizada);
        autorizadas.filter_map(|o| o.senal).min().map(|v| (v / 8) as i8)
    }

    pub fn revisar(&mut self, fw: &mut Firmware<'_>) -> Result<(), Fallo> {
        let quieta = core::mem::take(&mut self.actividad) == 0;
        let autorizada = self.estaciones.iter().any(|o| o.estado == EstadoEstacion::Autorizada);
        if quieta && !self.dormido && !self.sin_dormir && self.ahorro.activo && self.modo() == Some(Modo::Estacion) && autorizada {
            fw.ahorro(0, true).con("entrar al ahorro")?;
            if self.segundo_activo() {
                fw.ahorro(MACID_SEGUNDO, true).con("entrar al ahorro en el segundo enlace")?;
            }
            self.dormido = true;
        }
        Ok(())
    }

    /// Lo que el descriptor necesita saber de a quién va una trama.
    pub fn destino(&mut self, m: &Medio, envio: &Envio<'_>) -> Result<Destino, ErrorTx> {
        if self.interfaz.is_none_or(|i| i.id != envio.interfaz) {
            return Err(ErrorTx::Desconocida);
        }
        let otra = match envio.estacion {
            Some(id) => Some(self.estaciones.iter().find(|o| o.e.id == id).ok_or(ErrorTx::Desconocida)?),
            None => None,
        };
        let mut d = Destino { tasa_baja: m.tasa_baja(), ..Destino::default() };
        if let Some(o) = otra {
            d.macid = o.macid;
            // Entre MLD: por el enlace que se diga o, sin decirlo, por el que
            // elija el chip con el MACID principal.
            let mut id_enlace = None;
            let mut frecuencia = (m.banda, m.ancho);
            if self.multienlace() {
                d.mld = true;
                d.enlace_fijo = envio.enlace.is_some();
                d.banda = envio.enlace.map_or(0, |id| self.banda_del_enlace(id));
                if d.banda == 1 {
                    frecuencia = m.segundo.filter(|_| self.segundo_activo()).ok_or(ErrorTx::Desconocida)?;
                    d.macid = MACID_SEGUNDO;
                    d.tasa_baja = if frecuencia.0 == Banda::G2 { 0 } else { 4 };
                }
                id_enlace = self.enlace_de(d.banda);
            }
            if let Some(e) = en_enlace(&o.e, id_enlace) {
                let t = tasas_para(e, d.macid, frecuencia.0, self.cadenas_de(m), frecuencia.1);
                d.stbc = t.stbc;
                d.ldpc = t.ldpc;
            }
            if let Some(tid) = envio.tid {
                d.agregar = o.agregar.get(usize::from(tid & 7)).copied().flatten();
            }
        }
        if let Some((indice, de_estacion)) = envio.clave {
            let de = if de_estacion { envio.estacion } else { None };
            let c = self.claves.iter().find(|c| c.estacion == de && c.indice == indice).ok_or(ErrorTx::Desconocida)?;
            d.cifrado = Some(Sellado { tipo: c.tipo, indice: c.indice, entrada: c.entrada, numero: None });
        }
        self.actividad = self.actividad.saturating_add(1);
        Ok(d)
    }
}
