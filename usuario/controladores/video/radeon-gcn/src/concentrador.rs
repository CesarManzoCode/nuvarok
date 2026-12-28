//! Varios monitores por un conector DisplayPort, con concentrador (MST): las
//! ramas que se ofrecen como conectores, los flujos que van por el enlace y la
//! tabla de ranuras del lado de la gráfica. Del lado del concentrador habla
//! `pantalla::mst`. Fuentes: `I-088`.
//!
//! El enlace lo entrena el codificador propio del transmisor; cada flujo usa un
//! codificador digital suyo, conectado a ese transmisor, y una tubería.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::video::{Modo, TipoConector};
use controlador::{Causa, Fallo};
use pantalla::edid::Edid;
use pantalla::enlace::{self, Capacidades as CapacidadesDp, Enlace};
use pantalla::mst::{self, Red};

use crate::color;
use crate::mmio::Mmio;
use crate::modo::{self, Consola, Encendida, Encendido};
use crate::ordenes::{self, Codificador, accion_dig, accion_tx, modo_senal};
use crate::pantallas::{Activa, Pantallas, Salida, no_hay};
use crate::pll;
use crate::salidas::{self, CanalAux};
use crate::tablas::Camino;

/// El mismo registro en DCE 6 y 8 y en DCE 10 en adelante; se le suma la base
/// del codificador digital.
#[derive(Clone, Copy)]
struct R(u32, u32);

const DIG_BE_CNTL: R = R(0x1c50, 0x4a47);
const DP_MSE_RATE_CNTL: R = R(0x1ce1, 0x4acf);
const DP_MSE_RATE_UPDATE: R = R(0x1ce3, 0x4ad1);
const DP_MSE_SAT: [R; 3] = [R(0x1ce4, 0x4ad2), R(0x1ce5, 0x4ad3), R(0x1ce6, 0x4ad4)];
const DP_MSE_SAT_UPDATE: R = R(0x1ce7, 0x4ad5);
/// Pendiente de entrar y los 16 paquetes de cabecera que hay que dejar pasar.
const SAT_OCUPADA: u32 = 3 | 1 << 8;
const MODO_DIG_VARIOS: u32 = 5;
/// Lo que entra en la tabla de ranuras de la gráfica.
const FLUJOS_MAXIMOS: usize = 6;
const PLAZO_US: u64 = 100_000;

/// Un puerto de un concentrador que se ofrece como conector.
#[derive(Clone, Debug)]
pub struct Rama {
    /// La salida física de la que cuelga.
    pub padre: usize,
    pub puertos: Vec<u8>,
    pub presente: bool,
    /// Se fue: su número no se da a otro.
    pub retirada: bool,
}

/// Lo que ocupa un monitor encendido en el enlace.
#[derive(Clone, Copy, Debug)]
struct Flujo {
    salida: usize,
    dig: u8,
    /// Su número de carga, de 1 a 63.
    canal: u8,
    ranuras: u8,
}

/// El enlace ya entrenado y con qué se apaga.
#[derive(Clone, Copy)]
struct Subido {
    enlace: Enlace,
    phy: ordenes::Transmisor,
}

pub struct Concentrador {
    red: Red,
    pub caps: CapacidadesDp,
    subido: Option<Subido>,
    /// En el orden en que ocupan las ranuras.
    flujos: Vec<Flujo>,
}

impl Concentrador {
    /// Los codificadores digitales que usan sus flujos, con su salida.
    pub fn codificadores(&self) -> impl Iterator<Item = (usize, u8)> + '_ {
        self.flujos.iter().map(|f| (f.salida, f.dig))
    }

    /// El enlace entrenado o, sin entrenar, el mayor que dan los dos lados.
    pub fn enlace_previsto(&self, camino: &Camino) -> Option<Enlace> {
        match self.subido {
            Some(s) => Some(s.enlace),
            None => enlace::candidatos(&self.caps, &salidas::limites_dp(camino.hbr2), 1, 24 * 16, false).into_iter().next(),
        }
    }
}

/// Las ranuras que ocupa un modo en un enlace.
pub fn ranuras_de(m: &Modo, bpp_16: u32, e: &Enlace) -> Result<u8, Fallo> {
    mst::ranuras(mst::ancho(m.reloj_khz, bpp_16), e).ok_or_else(|| {
        Fallo::nuevo(Causa::NoSoportado, format!("{}×{} no cabe en el enlace del concentrador", m.ancho, m.alto))
    })
}

/// Si caben juntos los flujos con estas ranuras.
pub fn caben(ranuras: &[u8]) -> Result<(), Fallo> {
    let total: u32 = ranuras.iter().map(|&r| u32::from(r)).sum();
    if ranuras.len() > FLUJOS_MAXIMOS || total > u32::from(mst::RANURAS) {
        return Err(Fallo::nuevo(
            Causa::NoSoportado,
            format!("{} monitores piden {total} ranuras: el enlace tiene {}", ranuras.len(), mst::RANURAS),
        ));
    }
    Ok(())
}

fn en(consola: &Consola<'_>, r: R, dig: u8) -> u32 {
    let registro = if consola.dce < crate::chip::Dce::V10 { r.0 } else { r.1 };
    registro + modo::base_dig(consola.dce, dig)
}

/// Une o separa el codificador de un flujo y el transmisor.
fn conectar(consola: &Consola<'_>, primario: u8, dig: u8, si: bool) {
    let bit = 1u32 << (8 + u32::from(dig & 7));
    consola.mmio.cambiar(en(consola, DIG_BE_CNTL, primario), bit, if si { bit } else { 0 });
}

/// Carga la tabla de ranuras de la gráfica y manda el aviso de cambio.
fn cargar_tabla(consola: &Consola<'_>, primario: u8, flujos: &[Flujo]) -> Result<(), Fallo> {
    let mmio: &Mmio = consola.mmio;
    for (n, &registro) in DP_MSE_SAT.iter().enumerate() {
        let entrada = |k: usize| flujos.get(k).map_or(0, |f| u32::from(f.dig & 7) | u32::from(f.ranuras & 0x3f) << 8);
        mmio.escribir(en(consola, registro, primario), entrada(2 * n) | entrada(2 * n + 1) << 16);
    }
    let actualizar = en(consola, DP_MSE_SAT_UPDATE, primario);
    mmio.escribir(actualizar, 1);
    mmio.esperar("el cambio de la tabla de ranuras", actualizar, SAT_OCUPADA, 0, PLAZO_US)
}

/// Cuántas ranuras por paquete llena de media un flujo, en 6.26 bits.
fn fijar_tasa(consola: &Consola<'_>, dig: u8, pbn: u16, e: Option<&Enlace>) -> Result<(), Fallo> {
    let valor = match e {
        Some(e) => {
            let por_ranura = (u64::from(e.velocidad.simbolo_khz) * u64::from(e.carriles)).max(1);
            let pedido = u64::from(pbn) * 54_000;
            let mut entero = pedido / por_ranura;
            let mut resto = ((pedido % por_ranura) << 26).div_ceil(por_ranura);
            if resto >= 1 << 26 {
                entero += 1;
                resto = 0;
            }
            (entero.min(63) as u32) << 26 | resto as u32
        }
        None => 0,
    };
    consola.mmio.escribir(en(consola, DP_MSE_RATE_CNTL, dig), valor);
    consola.mmio.esperar("la tasa del flujo", en(consola, DP_MSE_RATE_UPDATE, dig), 1, 0, PLAZO_US)
}

fn codificador(camino: &Camino, dig: u8, e: &Enlace, pixel_khz: u32, bits: u8) -> Codificador {
    Codificador {
        dig,
        modo: modo_senal::DP_MST,
        carriles: e.carriles,
        pixel_khz,
        enlace_khz: e.velocidad.simbolo_khz,
        hpd: camino.hpd,
        bits,
    }
}

/// Entrena el enlace con el concentrador y deja el transmisor en varios flujos.
fn subir(
    consola: &Consola<'_>,
    aux: &mut CanalAux<'_>,
    camino: &Camino,
    primario: u8,
    caps: &CapacidadesDp,
    pixel_khz: u32,
) -> Result<Subido, Fallo> {
    let phy = consola.phy(camino, primario, modo_senal::DP_MST, 0, pll::NINGUNO);
    let inicial = Codificador {
        dig: primario,
        modo: modo_senal::DP_MST,
        carriles: phy.carriles,
        pixel_khz,
        enlace_khz: 0,
        hpd: camino.hpd,
        bits: 8,
    };
    let mut lado = consola.enlace_dp(&phy, &inicial, camino, 0);
    let hecho = enlace::entrenar(aux, &mut lado, caps, 1, 24 * 16, false)?;
    let phy = lado.phy;
    consola.mmio.cambiar(en(consola, DIG_BE_CNTL, primario), 7 << 16, MODO_DIG_VARIOS << 16);
    Ok(Subido { enlace: hecho, phy })
}

impl Pantallas {
    /// Pone al día los concentradores: abre los que aparecieron, cierra los que
    /// se fueron y mira qué cuelga. Dice si cambiaron los conectores.
    pub fn mirar_concentradores(&mut self, notas: &mut Vec<String>) -> bool {
        let mut cambio = false;
        for i in 0..self.salidas.len() {
            let s = &self.salidas[i];
            let puede = matches!(s.camino.tipo, TipoConector::DisplayPort | TipoConector::UsbC);
            if s.rama.is_some() || !puede {
                continue;
            }
            if !self.presente(i) {
                let s = &mut self.salidas[i];
                s.sin_red = false;
                if s.red.as_ref().is_some_and(|c| c.flujos.is_empty()) {
                    s.red = None;
                }
                cambio |= self.sincronizar(i, &[]);
                continue;
            }
            if self.salidas[i].red.is_none() {
                // Lo encendido por este módulo sin red es un monitor solo.
                if self.salidas[i].sin_red || self.salidas[i].activa.as_ref().is_some_and(|a| !a.heredada) {
                    continue;
                }
                match self.abrir_concentrador(i) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.salidas[i].sin_red = true;
                        continue;
                    }
                    Err(f) => {
                        self.salidas[i].sin_red = true;
                        notas.push(format!("FALLO: concentrador del conector {}: {f}", i + 1));
                        continue;
                    }
                }
            }
            let camino = self.salidas[i].camino.clone();
            let enlazado = self.placa.enlazado(&camino);
            let Some(mut aux) = enlazado.aux() else { continue };
            let Some(c) = self.salidas[i].red.as_mut() else { continue };
            if let Err(f) = c.red.atender(&mut aux) {
                notas.push(format!("concentrador del conector {}: {f}", i + 1));
            }
            let vistos: Vec<Vec<u8>> = c.red.monitores().map(|p| p.camino.clone()).collect();
            cambio |= self.sincronizar(i, &vistos);
        }
        cambio
    }

    /// Pone en varios flujos al concentrador de la salida `i`, si hay uno. Lo
    /// que dejó encendido el firmware por él se apaga antes.
    fn abrir_concentrador(&mut self, i: usize) -> Result<bool, Fallo> {
        let camino = self.salidas[i].camino.clone();
        let caps = {
            let enlazado = self.placa.enlazado(&camino);
            if !enlazado.es_displayport() {
                return Ok(false);
            }
            let Some(mut aux) = enlazado.aux() else { return Ok(false) };
            CapacidadesDp::leer(&mut aux, false)?
        };
        if !caps.mst {
            return Ok(false);
        }
        self.apagar(i)?;
        let enlazado = self.placa.enlazado(&camino);
        let Some(mut aux) = enlazado.aux() else { return Ok(false) };
        let red = Red::abrir(&mut aux)?;
        self.salidas[i].red = Some(Concentrador { red, caps, subido: None, flujos: Vec::new() });
        Ok(true)
    }

    /// Que las ramas de `padre` sean las que dicen `vistos`.
    fn sincronizar(&mut self, padre: usize, vistos: &[Vec<u8>]) -> bool {
        let mut cambio = false;
        for s in &mut self.salidas {
            let encendida = s.activa.is_some();
            let Some(r) = s.rama.as_mut().filter(|r| r.padre == padre && !r.retirada) else { continue };
            let esta = vistos.contains(&r.puertos);
            if r.presente != esta {
                r.presente = esta;
                s.edid = None;
                cambio = true;
            }
            if !esta && !encendida {
                r.retirada = true;
                s.conectado = false;
                cambio = true;
            }
        }
        let Some(camino) = self.salidas.get(padre).map(|s| s.camino.clone()) else { return cambio };
        for puertos in vistos {
            let conocida = self
                .salidas
                .iter()
                .any(|s| s.rama.as_ref().is_some_and(|r| r.padre == padre && !r.retirada && r.puertos == *puertos));
            if !conocida {
                let rama = Rama { padre, puertos: puertos.clone(), presente: true, retirada: false };
                self.salidas.push(Salida::nueva(camino.clone(), Some(rama)));
                cambio = true;
            }
        }
        cambio
    }

    /// El EDID del monitor de una rama.
    pub fn edid_de_rama(&mut self, i: usize) -> Result<Vec<u8>, Fallo> {
        let s = self.salidas.get(i).ok_or_else(|| no_hay(i))?;
        let (camino, rama) = (s.camino.clone(), s.rama.clone().ok_or_else(|| no_hay(i))?);
        let enlazado = self.placa.enlazado(&camino);
        let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
        let c = self.salidas.get_mut(rama.padre).and_then(|s| s.red.as_mut()).ok_or_else(sin_concentrador)?;
        let bytes = c.red.edid(&mut aux, &rama.puertos)?;
        self.salidas[i].edid = Some(bytes.clone());
        Ok(bytes)
    }

    /// Enciende el flujo de una rama en la tubería ya preparada.
    pub fn encender_rama(&mut self, i: usize, e: &Encendido<'_>) -> Result<Encendida, Fallo> {
        let s = self.salidas.get(i).ok_or_else(|| no_hay(i))?;
        let rama = s.rama.clone().ok_or_else(|| no_hay(i))?;
        let sonido = s.edid.as_deref().and_then(|b| Edid::leer(b).ok()).is_some_and(|m| m.audio().is_some());
        let camino = e.camino;
        let primario = modo::dig_de(camino)
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("la salida usa el codificador {:#04x}", camino.codificador)))?;
        // Los codificadores de las demás encendidas y el propio de cada
        // conector con algo enchufado no se toman.
        let mut tomados: Vec<u8> =
            self.salidas.iter().filter_map(|s| s.activa.as_ref()?.hecha.map(|h| h.dig)).collect();
        let reservados: Vec<u8> = (0..self.salidas.len())
            .filter(|&n| n != rama.padre && self.salidas[n].rama.is_none() && self.presente(n))
            .filter_map(|n| modo::dig_de(&self.salidas[n].camino))
            .collect();
        tomados.extend(reservados);

        let enlazado = self.placa.enlazado(camino);
        let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
        let consola = self.placa.consola();
        let c = self.salidas.get_mut(rama.padre).and_then(|s| s.red.as_mut()).ok_or_else(sin_concentrador)?;
        let libre = |d: u8| !tomados.contains(&d) && c.flujos.iter().all(|f| f.dig != d);
        let dig = if libre(primario) {
            primario
        } else {
            (0..modo::digs(self.placa.chip))
                .rev()
                .find(|&d| d != primario && libre(d))
                .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "no queda un codificador digital libre"))?
        };
        let bpp_16 = e.color.bpp_16();
        let pbn = mst::ancho(e.modo.reloj_khz, bpp_16);
        c.red.energia(&mut aux, &rama.puertos, true)?;
        let camino_ancho = c.red.ancho_camino(&mut aux, &rama.puertos)?;
        if pbn > camino_ancho.total {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("el modo pide {pbn} PBN y el camino hasta el monitor lleva {}", camino_ancho.total),
            ));
        }
        let previsto = c.enlace_previsto(camino).ok_or_else(|| {
            Fallo::nuevo(Causa::NoSoportado, format!("no hay enlace posible: {}", c.caps.describir()))
        })?;
        let mut ocupan: Vec<u8> = c.flujos.iter().map(|f| f.ranuras).collect();
        ocupan.push(ranuras_de(&e.modo, bpp_16, &previsto)?);
        caben(&ocupan)?;

        consola.ordenes.borrow_mut().fuente(consola.mmio, e.crtc, dig, modo_senal::DP_MST, e.color.bits)?;
        consola.formato(e.crtc, camino, &e.color);
        consola.reloj(e, previsto.velocidad.simbolo_khz, false)?;
        consola.programar_tiempos(e.crtc, &e.modo)?;
        consola.arrancar_tuberia(e.crtc)?;

        let subido = match c.subido {
            Some(s) => s,
            None => {
                let s = subir(&consola, &mut aux, camino, primario, &c.caps, e.modo.reloj_khz)?;
                c.subido = Some(s);
                s
            }
        };
        // El entrenamiento puede haber quedado por debajo de lo previsto.
        let ranuras = ranuras_de(&e.modo, bpp_16, &subido.enlace)?;
        let desde: u32 = 1 + c.flujos.iter().map(|f| u32::from(f.ranuras)).sum::<u32>();
        let canal = (1..=mst::RANURAS)
            .find(|n| c.flujos.iter().all(|f| f.canal != *n))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan números de flujo"))?;
        color::atributos_dp(consola.mmio, consola.dce, dig, &e.color);
        conectar(&consola, primario, dig, true);
        c.flujos.push(Flujo { salida: i, dig, canal, ranuras });
        let resultado = (|| -> Result<(), Fallo> {
            mst::repartir(&mut aux, canal, u8::try_from(desde).unwrap_or(u8::MAX), ranuras)?;
            cargar_tabla(&consola, primario, &c.flujos)?;
            fijar_tasa(&consola, dig, pbn, Some(&subido.enlace))?;
            let pedido = codificador(camino, dig, &subido.enlace, e.modo.reloj_khz, e.color.bits);
            consola.ordenes.borrow_mut().codificador(consola.mmio, &pedido, accion_dig::VIDEO_ENCENDER, 0)?;
            mst::esperar_cambio(&mut aux)?;
            c.red.reservar_camino(&mut aux, &rama.puertos, canal, pbn, sonido)
        })();
        if let Err(f) = resultado {
            let _ = self.apagar_rama(i);
            return Err(f);
        }
        Ok(Encendida { dig, enlace: Some(subido.enlace), phy: subido.phy })
    }

    /// Quita el flujo de una rama; con el último se apaga el enlace. El
    /// concentrador puede no estar ya: lo suyo que falle no detiene el apagado.
    pub fn apagar_rama(&mut self, i: usize) -> Result<(), Fallo> {
        let s = self.salidas.get(i).ok_or_else(|| no_hay(i))?;
        let (camino, rama) = (s.camino.clone(), s.rama.clone().ok_or_else(|| no_hay(i))?);
        let Some(primario) = modo::dig_de(&camino) else { return Ok(()) };
        let enlazado = self.placa.enlazado(&camino);
        let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
        let consola = self.placa.consola();
        let Some(c) = self.salidas.get_mut(rama.padre).and_then(|s| s.red.as_mut()) else { return Ok(()) };
        let Some(k) = c.flujos.iter().position(|f| f.salida == i) else { return Ok(()) };
        let flujo = c.flujos.remove(k);
        let _ = c.red.reservar_camino(&mut aux, &rama.puertos, flujo.canal, 0, false);
        // Se sueltan sus ranuras y se vuelven a dar las que venían después.
        let mut desde: u32 = 1 + c.flujos.iter().take(k).map(|f| u32::from(f.ranuras)).sum::<u32>();
        let _ = mst::repartir(&mut aux, flujo.canal, u8::try_from(desde).unwrap_or(u8::MAX), 0);
        for f in c.flujos.iter().skip(k) {
            let _ = mst::repartir(&mut aux, f.canal, u8::try_from(desde).unwrap_or(u8::MAX), f.ranuras);
            desde += u32::from(f.ranuras);
        }
        let mut resultado = cargar_tabla(&consola, primario, &c.flujos);
        let _ = mst::esperar_cambio(&mut aux);
        resultado = resultado.and(fijar_tasa(&consola, flujo.dig, 0, None));
        if let Some(s) = c.subido {
            let pedido = codificador(&camino, flujo.dig, &s.enlace, 0, 8);
            resultado = resultado.and(consola.ordenes.borrow_mut().codificador(
                consola.mmio,
                &pedido,
                accion_dig::VIDEO_APAGAR,
                0,
            ));
        }
        conectar(&consola, primario, flujo.dig, false);
        if c.flujos.is_empty() {
            if let Some(s) = c.subido.take() {
                resultado = resultado.and(consola.ordenes.borrow_mut().transmisor(
                    consola.mmio,
                    &s.phy,
                    accion_tx::APAGAR,
                    0,
                ));
            }
        }
        resultado
    }

    /// Devuelve a un solo flujo a todos los concentradores. Sus ramas tienen
    /// que estar apagadas.
    pub fn cerrar_concentradores(&mut self) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        for i in 0..self.salidas.len() {
            let Some(c) = self.salidas[i].red.take() else { continue };
            let camino = self.salidas[i].camino.clone();
            if let Some(mut aux) = self.placa.enlazado(&camino).aux() {
                if self.presente(i) {
                    fallos.extend(c.red.cerrar(&mut aux).err());
                }
            }
            self.sincronizar(i, &[]);
        }
        fallos
    }

    /// Olvida los concentradores sin hablarles: se quedaron sin energía. Las
    /// ramas conservan su número hasta que se los vuelva a mirar.
    pub fn olvidar_concentradores(&mut self) {
        for s in &mut self.salidas {
            s.red = None;
            s.sin_red = false;
        }
    }

    /// Las ranuras que pediría la rama `i` con `a`, y de qué salida cuelga.
    pub fn ranuras_de_rama(&self, i: usize, a: &Activa) -> Result<Option<(usize, u8)>, Fallo> {
        let Some(rama) = self.salidas.get(i).and_then(|s| s.rama.as_ref()) else { return Ok(None) };
        let padre = self.salidas.get(rama.padre).ok_or_else(|| no_hay(rama.padre))?;
        let c = padre.red.as_ref().ok_or_else(sin_concentrador)?;
        let e = c.enlace_previsto(&padre.camino).ok_or_else(sin_concentrador)?;
        Ok(Some((rama.padre, ranuras_de(&a.modo, a.color.bpp_16(), &e)?)))
    }
}

fn sin_concentrador() -> Fallo {
    Fallo::ausente("el concentrador DisplayPort")
}
