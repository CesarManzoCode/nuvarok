//! La red propia del chip: la interfaz (estación o punto de acceso), las
//! estaciones con su MACID, sus claves y sus acuerdos de agregación, la baliza
//! y el ahorro. De lo que pide el servicio a las órdenes del firmware.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{
    AccionBa, Ahorro, Baliza, Banda, CabeceraClave, Cifrado, Clave, Edca, Enlace, Envio, ErrorTx, Estacion,
    EstadoEstacion, Interfaz, Mac, Modo, UsoClave,
};

use crate::capacidades::{Cadenas, ESTACIONES, relleno_de, tasas_para};
use crate::descriptor::Sellado;
use crate::envio::Destino;
use crate::puerto::{self, Puerto};
use crate::red::{
    Asociada, CAMBIAR, CLIENTE_DEL_PUNTO, CREAR, Direcciones, Firmware, PAPEL_ESTACION, PAPEL_PUNTO, PROPIO_CLIENTE,
    PROPIO_PUNTO, Papel, QUITAR, RED_INFRAESTRUCTURA, RED_NINGUNA, RED_PUNTO,
};

/// Entradas de la memoria de claves y de la de acuerdos de estos chips.
const CLAVES: usize = 128;
const ACUERDOS: usize = 2;
/// Los números de las tramas que el firmware manda solo.
const PSPOLL: u8 = 0;
const NULA: u8 = 1;
const NULA_QOS: u8 = 2;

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

#[derive(Default)]
pub struct Conexion {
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
    /// Tramas enviadas desde la última revisión.
    actividad: u32,
    tramas_guardadas: bool,
}

/// Lo que hace falta del chip y del canal para cada operación.
#[derive(Clone, Copy)]
pub struct Medio {
    pub cadenas: Cadenas,
    pub banda: Banda,
    /// 0: 20 MHz, 1: 40, 2: 80.
    pub ancho: u8,
    /// Con arranque seguro las tablas de envío las lleva el chip.
    pub seguro: bool,
    pub por_usb: bool,
}

impl Medio {
    fn tasa_baja(&self) -> u16 {
        // CCK de 1 Mbit/s en 2,4 GHz; OFDM de 6 en las demás.
        if self.banda == Banda::G2 { 0 } else { 4 }
    }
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

impl Conexion {
    pub fn interfaz(&self) -> Option<Interfaz> {
        self.interfaz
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
                Papel { macid: 0, wifi: PAPEL_PUNTO, propio: PROPIO_PUNTO, red: RED_PUNTO, disparo: false, generacion }
            }
            _ => Papel {
                macid: 0,
                wifi: PAPEL_ESTACION,
                propio: PROPIO_CLIENTE,
                red: if self.unida() { RED_INFRAESTRUCTURA } else { RED_NINGUNA },
                disparo: self.unida() && he,
                generacion,
            },
        }
    }

    fn papel_de(macid: u8) -> Papel {
        Papel { macid, wifi: PAPEL_PUNTO, propio: CLIENTE_DEL_PUNTO, red: RED_PUNTO, disparo: false, generacion: 0 }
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
        let propia = interfaz.mac;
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
        let d = Direcciones { indice, valida, propia, otra, bssid, aid, color, claves: self.claves_de(de) };
        fw.direcciones(&papel, &d).con("poner la entrada de direcciones")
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

    fn poner_acceso(&self, fw: &mut Firmware<'_>, m: &Medio, edca: &[Edca; 4], ranura_corta: bool) -> Result<(), Fallo> {
        let ranura: u32 = if ranura_corta || m.banda != Banda::G2 { 9 } else { 20 };
        let sifs: u32 = if m.banda == Banda::G2 { 10 } else { 16 };
        // De fondo, normal, video y voz a la numeración del firmware.
        for (e, cola) in edca.iter().zip([1u8, 0, 2, 3]) {
            let exponente = |cw: u16| (u32::from(cw) + 1).checked_ilog2().unwrap_or(0).min(15);
            let aifs = (u32::from(e.aifsn) * ranura + sifs).min(0xff);
            let valor = u32::from(e.txop & 0x7ff) << 16 | exponente(e.cw_max) << 12 | exponente(e.cw_min) << 8 | aifs;
            fw.acceso(cola, valor)?;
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
        if enlace.id != 0 {
            return Err(Fallo::no_soportado("varios enlaces con este chip"));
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
            self.poner_acceso(fw, m, &enlace.edca, enlace.ranura_corta).con("poner el acceso al aire")?;
        }
        if enlace.color != 0 && (enlace.asociado || i.modo == Modo::PuntoAcceso) {
            puerto::color_bss(fw.r, fw.par.chip.es_be(), enlace.color, enlace.aid)?;
        }
        Ok(())
    }

    /// Como estación, deja de estar unida.
    fn soltar_red(&mut self, fw: &mut Firmware<'_>) -> Result<(), Fallo> {
        self.despertar(fw)?;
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

    /// Las tramas con que el firmware avisa al punto de que duerme o despierta.
    fn guardar_tramas(&mut self, fw: &mut Firmware<'_>, propia: Mac, punto: Mac, aid: u16) -> Result<(), Fallo> {
        if self.tramas_guardadas {
            return Ok(());
        }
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
        fw.guardar_trama(PSPOLL, &pspoll)?;
        fw.guardar_trama(NULA, &de_datos(0x48, false))?;
        fw.guardar_trama(NULA_QOS, &de_datos(0xc8, true))?;
        self.tramas_guardadas = true;
        fw.tramas_de(0, PSPOLL, NULA, NULA_QOS)
    }

    /// Todo lo que el firmware aprende de una estación que quedó asociada.
    fn asociar(&mut self, fw: &mut Firmware<'_>, m: &Medio, k: usize) -> Result<(), Fallo> {
        let Some(interfaz) = self.interfaz else { return Err(ausente()) };
        let Some(o) = self.estaciones.get(k) else { return Ok(()) };
        let (id, macid, e) = (o.e.id, o.macid, o.e.clone());
        let Some(enlace) = e.enlaces.first() else {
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
            return fw.tasas(&tasas).con("pasar las tasas al firmware");
        }
        self.poner_puerto(fw, RED_INFRAESTRUCTURA)?;
        fw.tabla_asociada(&tabla)?;
        fw.unir(&self.papel_propio(), true)?;
        self.direcciones(fw, None, true)?;
        fw.tasas(&tasas).con("pasar las tasas al firmware")?;
        if fw.par.chip.es_be() {
            puerto::disparo_eht(fw.r, tabla.generacion == 1)?;
        }
        let (color, aid, bssid) = self.enlace.as_ref().map_or((0, 0, e.mac), |x| (x.color, x.aid, x.bssid));
        if color != 0 {
            puerto::color_bss(fw.r, fw.par.chip.es_be(), color, aid)?;
        }
        self.guardar_tramas(fw, interfaz.mac, bssid, aid).con("guardar las tramas del ahorro")
    }

    fn desasociar(&mut self, fw: &mut Firmware<'_>, m: &Medio, k: usize) -> Result<(), Fallo> {
        let Some(o) = self.estaciones.get_mut(k) else { return Ok(()) };
        o.agregar = [None; 8];
        let (id, macid) = (o.e.id, o.macid);
        for i in 0..ACUERDOS {
            if self.acuerdos.get(i).is_some_and(|a| a.is_some_and(|a| a.0 == macid)) {
                fw.acuerdo(macid, i as u8, None)?;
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
        if e.multienlace || e.enlaces.len() > 1 {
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
            let macid = self.estaciones.get(k).map_or(0, |o| o.macid);
            match e.enlaces.first() {
                Some(x) => fw.tasas(&tasas_para(x, macid, m.banda, m.cadenas, m.ancho)),
                None => Ok(()),
            }
        } else if !asociada(estado) && asociada(antes) {
            self.desasociar(fw, m, k)
        } else {
            Ok(())
        }
    }

    pub fn quitar_estacion(&mut self, fw: &mut Firmware<'_>, m: &Medio, id: u16) -> Result<(), Fallo> {
        let k = self.indice(id)?;
        let Some(o) = self.estaciones.get(k) else { return Ok(()) };
        let (macid, estado) = (o.macid, o.estado);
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
        self.direcciones(fw, cliente, true)
    }

    pub fn agregacion(&mut self, fw: &mut Firmware<'_>, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        let k = self.indice(estacion)?;
        let Some(o) = self.estaciones.get_mut(k) else { return Ok(0) };
        let (macid, t) = (o.macid, usize::from(tid & 7));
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
                    fw.acuerdo(macid, i as u8, Some((tid, secuencia, ventana)))?;
                    if let Some(a) = self.acuerdos.get_mut(i) {
                        *a = Some((macid, tid));
                    }
                }
            }
            AccionBa::DejarDeRecibir => {
                if let Some(i) = self.acuerdos.iter().position(|a| *a == Some((macid, tid))) {
                    fw.acuerdo(macid, i as u8, None)?;
                    if let Some(a) = self.acuerdos.get_mut(i) {
                        *a = None;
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
        fw.ahorro(0, false).con("salir del ahorro")
    }

    /// El color del BSS de la red propia.
    pub fn color(&self) -> u8 {
        self.enlace.as_ref().map_or(0, |e| e.color)
    }

    pub fn dormido(&self) -> bool {
        self.dormido
    }

    /// Cada segundo: si se pidió ahorro y la estación unida no envió nada, el
    /// chip pasa a dormir entre balizas.
    /// Anota la señal de una trama recibida de una estación propia.
    pub fn oido(&mut self, trama: &[u8], senal: i8) {
        let Some(de) = trama.get(10..16) else { return };
        if senal == 0 {
            return;
        }
        if let Some(o) = self.estaciones.iter_mut().find(|o| o.e.mac[..] == *de) {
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
        if quieta && !self.dormido && self.ahorro.activo && self.modo() == Some(Modo::Estacion) && autorizada {
            fw.ahorro(0, true).con("entrar al ahorro")?;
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
            if let Some(e) = o.e.enlaces.first() {
                let t = tasas_para(e, o.macid, m.banda, m.cadenas, m.ancho);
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
