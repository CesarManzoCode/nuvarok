//! El túnel DisplayPort: un camino de vídeo sin freno y dos del canal auxiliar.
//!
//! Antes de encenderlo se le dice a cada extremo lo que admite el otro, bajándolo
//! si el enlace no alcanza. Después el monitor negocia con la tarjeta gráfica a
//! través del túnel, que puede tardar segundos: se mira de a poco, sin parar lo
//! demás. Las tarjetas que saben hacerlo piden luego justo el ancho que usan.

use alloc::format;

use controlador::{Causa, Fallo};

use super::{Banda, Clase, Estado, Tunel};
use crate::dominio::Dominio;
use crate::registros::{dp, poner, sacar, tipo};
use crate::rutas::{Camino, Freno};
use crate::topologia::{Ad, Modelo};

const SALTO_AUX: u16 = 8;
const SALTO_VIDEO: u16 = 9;
/// Lo que se espera a que el monitor negocie.
pub const PLAZO_MONITOR_NS: i64 = 12_000_000_000;
/// Cada cuánto se mira.
pub const PAUSA_MONITOR_MS: u64 = 50;

/// Velocidad por carril (Mbit/s) y carriles de un DisplayPort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Modo {
    velocidad: u32,
    carriles: u32,
}

const VELOCIDADES: [u32; 4] = [1620, 2700, 5400, 8100];

/// Los que se prueban cuando no cabe el mejor, de más a menos ancho.
const MENORES: [Modo; 12] = [
    Modo { velocidad: 8100, carriles: 4 },
    Modo { velocidad: 5400, carriles: 4 },
    Modo { velocidad: 8100, carriles: 2 },
    Modo { velocidad: 2700, carriles: 4 },
    Modo { velocidad: 5400, carriles: 2 },
    Modo { velocidad: 8100, carriles: 1 },
    Modo { velocidad: 1620, carriles: 4 },
    Modo { velocidad: 5400, carriles: 1 },
    Modo { velocidad: 2700, carriles: 2 },
    Modo { velocidad: 1620, carriles: 2 },
    Modo { velocidad: 2700, carriles: 1 },
    Modo { velocidad: 1620, carriles: 1 },
];

impl Modo {
    fn de(cap: u32) -> Modo {
        let velocidad = VELOCIDADES.get(sacar(cap, dp::CAP_VELOCIDAD) as usize).copied().unwrap_or(0);
        let carriles = match sacar(cap, dp::CAP_CARRILES) {
            n @ 0..=2 => 1 << n,
            _ => 0,
        };
        Modo { velocidad, carriles }
    }

    /// Contando las velocidades de DisplayPort 2.
    fn ampliado(cap: u32) -> Modo {
        let velocidad = if cap & dp::CAP_UHBR20 != 0 {
            20_000
        } else if cap & dp::CAP_UHBR13_5 != 0 {
            13_500
        } else if cap & dp::CAP_UHBR10 != 0 {
            10_000
        } else {
            return Modo::de(cap);
        };
        Modo { velocidad, ..Modo::de(cap) }
    }

    /// Lo que ocupa en el túnel, que quita la codificación del cable.
    fn banda(self) -> i32 {
        let bruto = self.velocidad * self.carriles;
        (if self.velocidad >= 10_000 { bruto * 128 / 132 } else { bruto * 8 / 10 }) as i32
    }

    /// Los códigos de velocidad y carriles de los registros.
    fn codigos(self) -> (u32, u32) {
        let v = VELOCIDADES.iter().position(|v| *v == self.velocidad).unwrap_or(0) as u32;
        (v, self.carriles.max(1).ilog2())
    }

    fn comun(self, otro: Modo) -> Modo {
        Modo { velocidad: self.velocidad.min(otro.velocidad), carriles: self.carriles.min(otro.carriles) }
    }
}

impl Dominio {
    fn dp_leer(&mut self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        let r = self.de_protocolo(a, desde)?;
        self.ad1(a, r)
    }

    fn dp_cambiar(&mut self, a: Ad, desde: u32, mascara: u32, campo: u32) -> Result<(), Fallo> {
        let r = self.de_protocolo(a, desde)?;
        let v = self.ad1(a, r)?;
        self.escribir_ad(a, r, &[poner(v, mascara, campo)])
    }

    pub(crate) fn encender_dp(&mut self, a: Ad, si: bool) -> Result<(), Fallo> {
        let r = self.de_protocolo(a, dp::CS_0)?;
        let bits = dp::CS_0_VIDEO | dp::CS_0_AUX;
        if si { self.cambiar_ad(a, r, 0, bits) } else { self.cambiar_ad(a, r, bits, 0) }
    }

    pub(crate) fn dp_encendido(&mut self, a: Ad) -> bool {
        self.dp_leer(a, dp::CS_0).is_ok_and(|v| v & (dp::CS_0_VIDEO | dp::CS_0_AUX) != 0)
    }

    /// La salida tiene un monitor conectado.
    pub(crate) fn dp_con_monitor(&mut self, a: Ad) -> bool {
        self.dp_leer(a, dp::CS_2).is_ok_and(|v| v & dp::CS_2_HPD != 0)
    }

    /// Los números de salto de un adaptador Thunderbolt; en USB4 son fijos.
    fn dp_saltos(&mut self, a: Ad, video: u16, envio: u16, recepcion: u16) -> Result<(), Fallo> {
        if self.topo.enr(a.e)?.es_usb4() {
            return Ok(());
        }
        let r = self.de_protocolo(a, dp::CS_0)?;
        let mut v = [0; 2];
        self.leer_ad(a, r, &mut v)?;
        v[0] = poner(v[0], dp::CS_0_SALTO_VIDEO, u32::from(video));
        v[1] = poner(v[1], dp::CS_1_SALTO_ENVIO, u32::from(envio));
        v[1] = poner(v[1], dp::CS_1_SALTO_RECEPCION, u32::from(recepcion));
        self.escribir_ad(a, r, &v)
    }

    /// Titan Ridge ya lo hace como USB4.
    fn dp_como_usb4(&self, a: Ad) -> bool {
        self.topo.ver(a.e).is_some_and(|x| x.es_usb4() || x.modelo == Modelo::TitanRidge)
    }

    // --- Reparto de ancho de banda ---

    fn dp_entrada_usb4(&self, a: Ad) -> bool {
        self.topo.ad(a).es(tipo::DP_ENTRADA) && self.topo.ver(a.e).is_some_and(|x| x.es_usb4())
    }

    fn dp_admite_reparto(&mut self, a: Ad) -> bool {
        self.dp_entrada_usb4(a) && self.dp_leer(a, dp::CAP_LOCAL).is_ok_and(|v| v & dp::CAP_REPARTO != 0)
    }

    /// La tarjeta gráfica tiene encendido el modo de reparto.
    pub(crate) fn dp_reparte(&mut self, a: Ad) -> bool {
        self.dp_entrada_usb4(a) && self.dp_leer(a, dp::CS_8).is_ok_and(|v| v & dp::CS_8_REPARTO != 0)
    }

    pub(crate) fn dp_grupo(&mut self, a: Ad) -> Result<u8, Fallo> {
        Ok(sacar(self.dp_leer(a, dp::CS_2)?, dp::CS_2_GRUPO) as u8)
    }

    /// De a cuántos Mbit/s se cuenta en esta entrada.
    fn dp_grano(&mut self, a: Ad) -> Result<i32, Fallo> {
        match sacar(self.dp_leer(a, dp::CS_2)?, dp::CS_2_GRANO) {
            n @ 0..=2 => Ok(250 << n),
            n => Err(Fallo::protocolo(format!("la entrada DP {} dice un grano de reparto {} que no existe", a.p, n))),
        }
    }

    /// Le dice a la tarjeta gráfica cuánto podría pedir.
    pub(crate) fn dp_estimar(&mut self, a: Ad, mbits: i32) -> Result<(), Fallo> {
        let grano = self.dp_grano(a)?;
        self.dp_cambiar(a, dp::CS_2, dp::CS_2_ESTIMADO, (mbits.max(0) / grano).min(0xFF) as u32)
    }

    fn dp_asignar(&mut self, a: Ad, mbits: i32) -> Result<(), Fallo> {
        let grano = self.dp_grano(a)?;
        self.dp_cambiar(a, dp::ESTADO, dp::ESTADO_ASIGNADO, (mbits.max(0) / grano).min(0xFF) as u32)?;
        self.dp_cambiar(a, dp::CS_2, dp::CS_2_ENTERADO, 1)?;
        self.dp_cambiar(a, dp::CS_2, dp::CS_2_ENTERADO, 0)?;
        let r = self.de_protocolo(a, dp::CS_8)?;
        self.esperar_ad(a, "la tarjeta gráfica al tomar su ancho", r, dp::CS_8_HAY_PEDIDO, 0, 500, 75).map(|_| ())
    }

    /// Lo que pide la tarjeta gráfica, si pide algo.
    pub(crate) fn dp_pedido(&mut self, a: Ad) -> Result<Option<i32>, Fallo> {
        let grano = self.dp_grano(a)?;
        let v = self.dp_leer(a, dp::CS_8)?;
        Ok((v & dp::CS_8_HAY_PEDIDO != 0).then(|| sacar(v, dp::CS_8_PEDIDO) as i32 * grano))
    }

    /// Lo más que puede usar la entrada, exacto y redondeado al grano hacia
    /// arriba.
    pub(crate) fn dp_tope(&mut self, a: Ad) -> Result<(i32, i32), Fallo> {
        let banda = Modo::ampliado(self.dp_leer(a, dp::CAP_LOCAL)?).banda();
        let grano = self.dp_grano(a)?;
        Ok((banda, (banda + grano - 1) / grano * grano))
    }

    fn dp_asignado_ahora(&mut self, a: Ad) -> Result<i32, Fallo> {
        let grano = self.dp_grano(a)?;
        let v = sacar(self.dp_leer(a, dp::ESTADO)?, dp::ESTADO_ASIGNADO) as i32 * grano;
        let (exacto, redondo) = self.dp_tope(a)?;
        Ok(if v == redondo { exacto } else { v })
    }

    fn dp_monitor_listo(&mut self, a: Ad) -> Result<bool, Fallo> {
        Ok(self.dp_leer(a, dp::CAP_COMUN)? & dp::CAP_DPRX_LISTO != 0)
    }

    /// Lo que ocupa un túnel ahora.
    pub(crate) fn dp_consumido(&mut self, id: u32) -> Result<Banda, Fallo> {
        let Some(t) = self.tuneles.get(&id) else { return Ok(Banda::default()) };
        if t.estado == Estado::Apagado {
            return Ok(Banda::default());
        }
        let (a, reparto) = (t.origen, t.reparto);
        let baja = self.hacia_abajo(t.origen, t.destino);
        let generacion = self.topo.enr(a.e)?.generacion;
        let cap = if self.dp_como_usb4(a) {
            if !self.dp_monitor_listo(a)? {
                // Todavía no se sabe: se cuenta lo más que puede llegar a ser.
                dp::CAP_REMOTA
            } else if reparto && self.dp_reparte(a) {
                return Ok(Banda::sentido(baja, self.dp_asignado_ahora(a)?));
            } else {
                dp::CAP_COMUN
            }
        } else if generacion >= 2 {
            dp::CAP_REMOTA
        } else {
            return Ok(Banda::default());
        };
        Ok(Banda::sentido(baja, Modo::de(self.dp_leer(a, cap)?).banda()))
    }

    /// Lo que tiene asignado, en el sentido del túnel.
    pub(crate) fn dp_asignado(&mut self, id: u32) -> Result<i32, Fallo> {
        let t = self.tuneles.get(&id).ok_or_else(|| Fallo::ausente("el túnel DisplayPort"))?;
        if t.estado != Estado::Activo {
            return Err(Fallo::nuevo(Causa::Suspendido, "el monitor todavía no termina de negociar"));
        }
        let (a, reparto, baja) = (t.origen, t.reparto, self.hacia_abajo(t.origen, t.destino));
        if reparto && self.dp_reparte(a) {
            return self.dp_asignado_ahora(a);
        }
        Ok(self.dp_consumido(id)?.en(baja))
    }

    /// Le da `mbits` a la tarjeta gráfica de un túnel.
    pub(crate) fn dp_dar(&mut self, id: u32, mbits: i32) -> Result<(), Fallo> {
        let a = match self.tuneles.get(&id) {
            Some(t) if t.estado == Estado::Activo => t.origen,
            _ => return Err(Fallo::nuevo(Causa::Suspendido, "el monitor todavía no termina de negociar")),
        };
        if !self.dp_reparte(a) {
            return Err(Fallo::no_soportado("repartir el ancho de esta entrada DisplayPort"));
        }
        let tope = self.dp_tope(a)?.1;
        self.dp_asignar(a, mbits.min(tope))?;
        if let Some(t) = self.tuneles.get_mut(&id) {
            t.reparto = true;
        }
        Ok(())
    }

    // --- Encender y apagar ---

    /// Pide el turno para cambiar lo que admite cada extremo.
    fn dp_saludar(&mut self, entrada: Ad, salida: Ad) -> Result<(), Fallo> {
        if !self.dp_como_usb4(entrada) || !self.dp_como_usb4(salida) {
            return Ok(());
        }
        let r = self.de_protocolo(salida, dp::ESTADO)?;
        self.cambiar_ad(salida, r, 0, dp::ESTADO_USB4 | dp::ESTADO_SALUDO)?;
        self.esperar_ad(salida, "la salida DisplayPort al preparar el túnel", r, dp::ESTADO_SALUDO, 0, 3000, 125).map(|_| ())
    }

    pub(super) fn dp_preparar(&mut self, t: &mut Tunel) -> Result<(), Fallo> {
        let (entrada, salida) = (t.origen, t.destino);
        let baja = self.hacia_abajo(entrada, salida);
        let generacion = |d: &Dominio, a: Ad| d.topo.ver(a.e).map_or(0, |x| x.generacion);
        t.reparto = false;
        if generacion(self, entrada) >= 2 && generacion(self, salida) >= 2 {
            self.dp_intercambiar(entrada, salida, t.maximo.en(baja))?;
        }
        if !self.opciones.reparto_dp || !self.dp_admite_reparto(entrada) {
            return Ok(());
        }
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_ADMINISTRADOR, u32::from(self.numero))?;
        self.dp_ofrecer_reparto(entrada, salida, t.maximo.en(baja))
    }

    /// Le da a cada extremo lo que admite el otro.
    fn dp_intercambiar(&mut self, entrada: Ad, salida: Ad, libre: i32) -> Result<(), Fallo> {
        self.dp_saludar(entrada, salida)?;
        let cap_entrada = self.dp_leer(entrada, dp::CAP_LOCAL)?;
        let mut cap_salida = self.dp_leer(salida, dp::CAP_LOCAL)?;
        let r = self.de_protocolo(salida, dp::CAP_REMOTA)?;
        self.escribir_ad(salida, r, &[cap_entrada])?;
        let (de_entrada, de_salida) = (Modo::de(cap_entrada), Modo::de(cap_salida));
        if libre != 0 && de_salida.banda() > libre {
            let tope = de_entrada.comun(de_salida);
            let menor = MENORES
                .iter()
                .find(|m| m.velocidad <= tope.velocidad && m.carriles <= tope.carriles && m.banda() <= libre)
                .ok_or_else(|| Fallo::nuevo(Causa::Lleno, format!("con {} Mbit/s libres no cabe ningún modo DisplayPort", libre)))?;
            let (velocidad, carriles) = menor.codigos();
            cap_salida = poner(cap_salida, dp::CAP_VELOCIDAD, velocidad);
            cap_salida = poner(cap_salida, dp::CAP_CARRILES, carriles);
            self.anotar(format!(
                "DisplayPort baja a {} Mbit/s por {} carriles: hay {} Mbit/s libres",
                menor.velocidad, menor.carriles, libre
            ));
        }
        // Un Titan Ridge de aparato no sigue el entrenamiento por repetidores.
        if self.topo.enr(salida.e)?.modelo == Modelo::TitanRidge && self.topo.ruta(salida.e) != 0 {
            cap_salida |= dp::CAP_LTTPR_SIN_TRANSPARENTE;
        }
        let r = self.de_protocolo(entrada, dp::CAP_REMOTA)?;
        self.escribir_ad(entrada, r, &[cap_salida])
    }

    fn dp_ofrecer_reparto(&mut self, entrada: Ad, salida: Ad, libre: i32) -> Result<(), Fallo> {
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_REPARTO, 1)?;
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_GRUPO, u32::from(self.topo.ad(entrada).grupo.unwrap_or(0)))?;
        let (a, b) = (self.dp_leer(entrada, dp::CAP_LOCAL)?, self.dp_leer(salida, dp::CAP_LOCAL)?);
        // Lo que se puede sin reducir nada, con las velocidades de siempre.
        let entero = Modo::de(a).comun(Modo::de(b));
        let (velocidad, carriles) = entero.codigos();
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_VELOCIDAD, velocidad)?;
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_CARRILES, carriles)?;
        // El grano más fino con que lo máximo cabe en ocho bits.
        let mayor = Modo::ampliado(a).comun(Modo::ampliado(b)).banda();
        let grano = (0..2u32).find(|n| mayor / (250 << n) <= 255).unwrap_or(2);
        self.dp_cambiar(entrada, dp::CS_2, dp::CS_2_GRANO, grano)?;
        self.dp_estimar(entrada, libre)?;
        // Hasta que pida, no tiene nada asignado.
        self.dp_asignar(entrada, 0)
    }

    pub(super) fn dp_extremos(&mut self, t: &Tunel, si: bool) -> Result<(), Fallo> {
        let hay_salida = self.topo.ad(t.destino).es(tipo::DP_SALIDA);
        if si {
            if let [video, ida, vuelta] = &t.caminos[..] {
                let (v, i, r) = (video.primero(), ida.primero(), vuelta.ultimo());
                self.dp_saltos(t.origen, v, i, r)?;
                self.dp_saltos(t.destino, video.ultimo(), vuelta.primero(), ida.ultimo())?;
            }
        } else {
            let limpia = self.de_protocolo(t.origen, dp::CS_3).and_then(|r| self.cambiar_ad(t.origen, r, 0, dp::CS_3_LIMPIAR_HPD));
            if let Err(f) = limpia {
                self.anotar(format!("al limpiar la conexión de la entrada DP {}: {}", t.origen.p, f));
            }
            let _ = self.dp_saltos(t.origen, 0, 0, 0);
            if hay_salida {
                let _ = self.dp_saltos(t.destino, 0, 0, 0);
            }
        }
        let r = self.encender_dp(t.origen, si);
        if si {
            r?;
            return if hay_salida { self.encender_dp(t.destino, true) } else { Ok(()) };
        }
        // Al apagar, la salida se apaga aunque la entrada ya no conteste.
        if hay_salida { self.encender_dp(t.destino, false).and(r) } else { r }
    }

    pub(super) fn dp_terminar(&mut self, t: &Tunel) {
        if self.dp_admite_reparto(t.origen) && self.dp_reparte(t.origen) {
            if let Err(f) = self.dp_cambiar(t.origen, dp::CS_2, dp::CS_2_REPARTO, 0) {
                self.anotar(format!("al dejar de repartir en la entrada DP {}: {}", t.origen.p, f));
            }
        }
    }

    /// Mira si el monitor de un túnel ya negoció. `None`: todavía no.
    pub(crate) fn dp_mirar(&mut self, id: u32) -> Option<Result<(), Fallo>> {
        let t = self.tuneles.get(&id)?;
        let (a, limite) = (t.origen, t.limite);
        if self.dp_como_usb4(a) {
            match self.dp_monitor_listo(a) {
                Ok(true) => {}
                Ok(false) if biblioteca::tiempo::monotonico() < limite => return None,
                Ok(false) => return Some(Err(Fallo::plazo("la negociación del monitor"))),
                Err(f) => return Some(Err(f)),
            }
        }
        self.tuneles.get_mut(&id)?.estado = Estado::Activo;
        Some(Ok(()))
    }

    // --- Trazado ---

    fn dp_vestir(&mut self, camino: &mut Camino, video: bool, ahorro: bool) {
        (camino.prioridad, camino.peso) = if video { (1, 1) } else { (2, 1) };
        camino.freno = if video { Freno::Ninguno } else { Freno::Interno };
        for s in &mut camino.saltos {
            let x = self.topo.ad(s.entrada);
            let Some(e) = self.topo.ver(s.entrada.e) else { continue };
            let (c, v2) = (e.creditos, e.usb4 >= 2);
            let reparte = self.reparte_creditos(s.entrada);
            if !video {
                s.creditos = if reparte { c.dp_aux } else { 1 };
            } else if !reparte {
                s.sin_control = x.creditos.saturating_sub(2).min(12);
            } else {
                let puestos = sacar(x.cs4, crate::registros::ad::CS_4_SIN_CONTROL) as u16;
                if puestos.checked_div(c.dp_video).unwrap_or(0) > self.creditos_libres(s.entrada).1 {
                    self.anotar(format!("al carril {} no le quedan búferes de vídeo: la imagen puede fallar", s.entrada.p));
                } else {
                    s.sin_control = c.dp_video;
                }
            }
            s.ahorro = ahorro && v2 && x.es_carril() && self.topo.ad(s.salida).es_carril();
        }
    }

    /// Un túnel DisplayPort sin encender. `carril` es por cuál va si el enlace no
    /// los tiene unidos.
    pub(crate) fn dp_nuevo(&mut self, entrada: Ad, salida: Ad, carril: u8, libre: Banda) -> Result<Tunel, Fallo> {
        let mut t = Tunel::nuevo(Clase::Dp, entrada, salida);
        t.maximo = libre;
        let ahorro = self.topo.enr(entrada.e)?.usb4 >= 2;
        for (desde, hasta, salto, nombre) in [
            (entrada, salida, SALTO_VIDEO, "vídeo"),
            (entrada, salida, SALTO_AUX, "auxiliar de ida"),
            (salida, entrada, SALTO_AUX, "auxiliar de vuelta"),
        ] {
            match self.trazar((desde, salto), (hasta, salto), carril, nombre) {
                Ok(mut c) => {
                    self.dp_vestir(&mut c, salto == SALTO_VIDEO, ahorro);
                    t.caminos.push(c);
                }
                Err(f) => {
                    self.descartar_tunel(&mut t);
                    return Err(f);
                }
            }
        }
        Ok(t)
    }

    pub(super) fn dp_descubrir(&mut self, entrada: Ad, apartar: bool) -> Result<Option<Tunel>, Fallo> {
        if !self.dp_encendido(entrada) {
            return Ok(None);
        }
        let mut t = Tunel::nuevo(Clase::Dp, entrada, entrada);
        match self.dp_descubrir_caminos(&mut t, apartar) {
            Ok(()) => {
                t.estado = Estado::Activo;
                Ok(Some(t))
            }
            Err(f) => {
                self.desechar_tunel(t);
                Err(f)
            }
        }
    }

    fn dp_descubrir_caminos(&mut self, t: &mut Tunel, apartar: bool) -> Result<(), Fallo> {
        let entrada = t.origen;
        let mut video = self.descubrir_camino(entrada, SALTO_VIDEO, apartar, "vídeo")?;
        self.dp_vestir(&mut video, true, false);
        t.destino = video.saltos.last().map_or(entrada, |s| s.salida);
        t.caminos.push(video);
        let mut ida = self.descubrir_camino(entrada, SALTO_AUX, apartar, "auxiliar de ida")?;
        self.dp_vestir(&mut ida, false, false);
        t.caminos.push(ida);
        let n = self.origen_de_camino(t.destino, entrada, SALTO_AUX)?;
        let mut vuelta = self.descubrir_camino(t.destino, n, apartar, "auxiliar de vuelta")?;
        self.dp_vestir(&mut vuelta, false, false);
        t.caminos.push(vuelta);
        if !self.topo.ad(t.destino).es(tipo::DP_SALIDA) || !self.dp_encendido(t.destino) || !self.dp_con_monitor(t.destino) {
            return Err(Fallo::ausente("la salida DisplayPort con su monitor"));
        }
        Ok(())
    }
}
