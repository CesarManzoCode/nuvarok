//! Lo que une la gráfica con cada monitor: la pata de enchufe, el I²C manejado
//! a mano por sus patas, el canal AUX (lo hace una orden del BIOS) y el lado de
//! la gráfica del enlace DisplayPort.

use alloc::format;
use alloc::vec::Vec;
use core::cell::RefCell;

use controlador::fallo::{Con, Fallo};
use controlador::{Causa, espera};
use pantalla::canal_aux::{self, Aux, Contestacion, DdcPorAux};
use pantalla::ddc::{self, Datos, Ddc, Tramo};
use pantalla::enlace::{Ajuste, Enlace, Limites, Patron, Transmisor as LadoGrafica};

use crate::chip::Dce;
use crate::mmio::Mmio;
use crate::ordenes::{self, Ordenes, accion_dig, accion_tx};
use crate::reg;
use crate::tablas::{Camino, ENTRADA, LineaI2c, MASCARA, SALIDA, VALOR};

// --- Enchufe ----------------------------------------------------------------------------

/// El primer registro de la pata `n`.
fn base_hpd(dce: Dce, n: u8) -> u32 {
    if dce < Dce::V10 { reg::HPD_DCE8 + 3 * u32::from(n) } else { reg::HPD_DCE10 + 8 * u32::from(n) }
}

/// Enciende la detección y pide el aviso del próximo cambio.
pub fn preparar_hpd(mmio: &Mmio, dce: Dce, n: u8) {
    let base = base_hpd(dce, n);
    mmio.cambiar(base + reg::HPD_CONTROL, 0, reg::HPD_EN);
    rearmar_hpd(mmio, dce, n);
}

pub fn presente(mmio: &Mmio, dce: Dce, n: u8) -> bool {
    mmio.leer(base_hpd(dce, n) + reg::HPD_INT_STATUS) & reg::HPD_SENSE != 0
}

/// Confirma el aviso y apunta la polaridad al cambio contrario.
pub fn rearmar_hpd(mmio: &Mmio, dce: Dce, n: u8) {
    let base = base_hpd(dce, n);
    let polaridad = if presente(mmio, dce, n) { 0 } else { reg::HPD_INT_POLARITY };
    mmio.cambiar(
        base + reg::HPD_INT_CONTROL,
        reg::HPD_INT_POLARITY,
        polaridad | reg::HPD_INT_ACK | reg::HPD_INT_EN,
    );
}

pub fn callar_hpd(mmio: &Mmio, dce: Dce, n: u8) {
    mmio.cambiar(base_hpd(dce, n) + reg::HPD_INT_CONTROL, reg::HPD_INT_EN, 0);
}

// --- I²C por las patas ------------------------------------------------------------------

/// Medio periodo del reloj: 50 kHz.
const MEDIO_US: u64 = 10;
/// Cuánto puede retener el reloj un monitor.
const ESTIRADO_US: u64 = 2200;

/// Un bus I²C movido por programa: cada línea se suelta (sube sola) o se tira a
/// cero haciéndola salida.
pub struct I2cPatas<'a> {
    pub mmio: &'a Mmio,
    pub linea: LineaI2c,
}

#[derive(Clone, Copy)]
enum Hilo {
    Reloj,
    Datos,
}

impl I2cPatas<'_> {
    fn patas(&self, hilo: Hilo) -> &[crate::tablas::Pata; 4] {
        match hilo {
            Hilo::Reloj => &self.linea.reloj,
            Hilo::Datos => &self.linea.datos,
        }
    }

    fn poner(&self, hilo: Hilo, que: usize, si: bool) {
        let p = self.patas(hilo)[que];
        self.mmio.cambiar(p.registro, p.bit, if si { p.bit } else { 0 });
        let _ = self.mmio.leer(p.registro);
    }

    fn leer(&self, hilo: Hilo) -> bool {
        let p = self.patas(hilo)[ENTRADA];
        self.mmio.leer(p.registro) & p.bit != 0
    }

    fn linea_en(&self, hilo: Hilo, alta: bool) {
        self.poner(hilo, SALIDA, !alta);
        espera::pausa_us(MEDIO_US);
    }

    fn subir_reloj(&self) -> Result<(), Fallo> {
        self.poner(Hilo::Reloj, SALIDA, false);
        espera::exigir("el reloj del I²C quedó abajo", ESTIRADO_US, || self.leer(Hilo::Reloj))?;
        espera::pausa_us(MEDIO_US);
        Ok(())
    }

    fn tomar(&self) {
        if self.linea.con_motor {
            // Las patas al modo de I²C por programa.
            self.mmio.cambiar(self.linea.reloj[MASCARA].registro, 1 << 16, 0);
        }
        for hilo in [Hilo::Reloj, Hilo::Datos] {
            self.poner(hilo, VALOR, false);
            self.poner(hilo, SALIDA, false);
            self.poner(hilo, MASCARA, true);
        }
    }

    fn soltar(&self) {
        for hilo in [Hilo::Reloj, Hilo::Datos] {
            self.poner(hilo, SALIDA, false);
            self.poner(hilo, MASCARA, false);
        }
    }

    fn inicio(&self) -> Result<(), Fallo> {
        self.linea_en(Hilo::Datos, true);
        self.subir_reloj()?;
        if !self.leer(Hilo::Datos) {
            return Err(Fallo::protocolo("la línea de datos del I²C está tomada"));
        }
        self.linea_en(Hilo::Datos, false);
        self.linea_en(Hilo::Reloj, false);
        Ok(())
    }

    fn parada(&self) {
        self.linea_en(Hilo::Datos, false);
        let _ = self.subir_reloj();
        self.linea_en(Hilo::Datos, true);
    }

    fn bit(&self, sale: bool) -> Result<bool, Fallo> {
        self.linea_en(Hilo::Datos, sale);
        self.subir_reloj()?;
        let entra = self.leer(Hilo::Datos);
        self.linea_en(Hilo::Reloj, false);
        Ok(entra)
    }

    /// Manda un byte; dice si lo aceptaron.
    fn mandar(&self, byte: u8) -> Result<bool, Fallo> {
        for n in (0..8).rev() {
            self.bit(byte >> n & 1 != 0)?;
        }
        Ok(!self.bit(true)?)
    }

    fn recibir(&self, seguir: bool) -> Result<u8, Fallo> {
        let mut byte = 0u8;
        for _ in 0..8 {
            byte = byte << 1 | u8::from(self.bit(true)?);
        }
        self.bit(!seguir)?;
        Ok(byte)
    }

    fn tramos(&self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        for t in tramos {
            self.inicio()?;
            let lee = matches!(t.datos, Datos::Leer(_));
            if !self.mandar(t.direccion << 1 | u8::from(lee))? {
                return Err(Fallo::nuevo(Causa::Rechazado, format!("I²C: nadie contesta en {:#04x}", t.direccion)));
            }
            match &mut t.datos {
                Datos::Escribir(bytes) => {
                    for &b in bytes.iter() {
                        if !self.mandar(b)? {
                            return Err(Fallo::nuevo(Causa::Rechazado, format!("I²C: {:#04x} no acepta un byte", t.direccion)));
                        }
                    }
                }
                Datos::Leer(destino) => {
                    let largo = destino.len();
                    for (n, b) in destino.iter_mut().enumerate() {
                        *b = self.recibir(n + 1 < largo)?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Ddc for I2cPatas<'_> {
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo> {
        self.tomar();
        let resultado = self.tramos(tramos);
        self.parada();
        self.soltar();
        resultado
    }
}

// --- Canal AUX --------------------------------------------------------------------------

/// El canal AUX de un conector. Las órdenes se comparten con quien mueve el
/// transmisor durante el entrenamiento.
pub struct CanalAux<'a> {
    pub mmio: &'a Mmio,
    pub ordenes: &'a RefCell<Ordenes>,
    pub linea: u8,
    pub hpd: u8,
}

impl Aux for CanalAux<'_> {
    fn transaccion(&mut self, orden: u8, direccion: u32, escribir: &[u8], leer: &mut [u8]) -> Result<Contestacion, Fallo> {
        let escribe = escribir.len().min(canal_aux::MAXIMO);
        let largo = escribe.max(leer.len().min(canal_aux::MAXIMO));
        let mut peticion = [0u8; 4 + canal_aux::MAXIMO];
        let total = if largo == 0 { 3 } else { 4 + escribe };
        peticion[0] = direccion as u8;
        peticion[1] = (direccion >> 8) as u8;
        peticion[2] = (orden << 4) | ((direccion >> 16) as u8 & 0xf);
        peticion[3] = (largo.saturating_sub(1) as u8) | (total as u8) << 4;
        peticion[4..4 + escribe].copy_from_slice(&escribir[..escribe]);
        let (estado, contestados) =
            self.ordenes.borrow_mut().aux(self.mmio, self.linea, self.hpd, &peticion[..4 + escribe], leer)?;
        match estado {
            1 => Err(Fallo::plazo("el monitor no contesta por AUX")),
            2 => Err(Fallo::protocolo("canal AUX: la petición está mal armada")),
            3 => Err(Fallo::protocolo("canal AUX: error en la línea")),
            _ => Ok(Contestacion { codigo: estado >> 4, bytes: if escribe > 0 { escribe } else { contestados } }),
        }
    }
}

// --- Lectura del monitor ----------------------------------------------------------------

/// Por dónde se habla con el monitor de un conector.
pub struct Enlazado<'a> {
    pub mmio: &'a Mmio,
    pub ordenes: &'a RefCell<Ordenes>,
    pub lineas: &'a [LineaI2c],
    pub camino: &'a Camino,
}

impl<'a> Enlazado<'a> {
    pub fn aux(&self) -> Option<CanalAux<'a>> {
        Some(CanalAux {
            mmio: self.mmio,
            ordenes: self.ordenes,
            linea: self.camino.linea_i2c?,
            hpd: self.camino.hpd.unwrap_or(0),
        })
    }

    pub fn patas(&self) -> Option<I2cPatas<'a>> {
        let id = self.camino.linea_i2c?;
        let linea = *self.lineas.iter().find(|l| l.id == id)?;
        Some(I2cPatas { mmio: self.mmio, linea })
    }

    /// Si del otro lado hay un monitor DisplayPort de verdad y no un adaptador
    /// pasivo a HDMI o DVI: contesta la versión de su DPCD.
    pub fn es_displayport(&self) -> bool {
        use controlador::familias::video::TipoConector as T;
        matches!(self.camino.tipo, T::DisplayPort | T::Edp | T::UsbC)
            && self.aux().is_some_and(|mut a| canal_aux::leer_uno(&mut a, 0).is_ok_and(|v| v != 0))
    }

    /// Hace `f` con el I²C del monitor, por donde corresponda.
    pub fn con_ddc<T>(&self, f: impl FnOnce(&mut dyn Ddc) -> Result<T, Fallo>) -> Result<T, Fallo> {
        if self.es_displayport() {
            let mut aux = self.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
            return f(&mut DdcPorAux(&mut aux)).con("I²C por AUX");
        }
        let Some(mut patas) = self.patas() else {
            return Err(Fallo::no_soportado("la placa no dice por qué línea I²C se lee este conector"));
        };
        f(&mut patas)
    }

    pub fn edid(&self) -> Result<Vec<u8>, Fallo> {
        self.con_ddc(|d| ddc::leer_edid(d))
    }
}

// --- El lado de la gráfica del enlace DisplayPort ----------------------------------------

/// El codificador y el PHY de una salida mientras se entrena su enlace.
pub struct EnlaceDp<'a> {
    pub mmio: &'a Mmio,
    pub ordenes: &'a RefCell<Ordenes>,
    pub phy: ordenes::Transmisor,
    pub codificador: ordenes::Codificador,
    pub hbr2: bool,
    /// Lo que se le dice al codificador que es el otro extremo (eDP).
    pub modo_panel: u8,
    /// Ya se le dijo que empieza el entrenamiento.
    pub entrenando: bool,
}

impl EnlaceDp<'_> {
    fn dig(&mut self, accion: u8) -> Result<(), Fallo> {
        self.ordenes.borrow_mut().codificador(self.mmio, &self.codificador, accion, self.modo_panel)
    }

    fn tx(&mut self, accion: u8, ajuste: u8) -> Result<(), Fallo> {
        self.ordenes.borrow_mut().transmisor(self.mmio, &self.phy, accion, ajuste)
    }

    fn tomar(&mut self, e: &Enlace) {
        self.phy.carriles = e.carriles;
        self.phy.reloj_khz = e.velocidad.simbolo_khz;
        self.codificador.carriles = e.carriles;
        self.codificador.enlace_khz = e.velocidad.simbolo_khz;
    }
}

/// Hasta dónde llega el lado de la gráfica de un enlace DisplayPort; `hbr2` es
/// lo que la placa dice de esa salida.
pub fn limites_dp(hbr2: bool) -> Limites {
    Limites {
        carriles: 4,
        simbolo_khz: if hbr2 { 540_000 } else { 270_000 },
        voltaje: 3,
        preenfasis: 3,
        patron3: hbr2,
        patron4: false,
    }
}

impl LadoGrafica for EnlaceDp<'_> {
    fn limites(&self) -> Limites {
        limites_dp(self.hbr2)
    }

    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo> {
        self.tomar(enlace);
        self.entrenando = false;
        self.dig(accion_dig::PREPARAR)?;
        self.dig(accion_dig::MODO_PANEL)?;
        self.tx(accion_tx::ENCENDER, 0)
    }

    fn patron(&mut self, _enlace: &Enlace, patron: Patron) -> Result<(), Fallo> {
        match patron {
            Patron::Entrenar(n) => {
                if !self.entrenando {
                    self.dig(accion_dig::PATRON_INICIO)?;
                    self.entrenando = true;
                }
                self.dig(match n {
                    1 => accion_dig::PATRON1,
                    2 => accion_dig::PATRON2,
                    3 => accion_dig::PATRON3,
                    _ => accion_dig::PATRON4,
                })
            }
            Patron::Normal { .. } => {
                self.entrenando = false;
                self.dig(accion_dig::ENTRENADO)
            }
        }
    }

    fn ajustar(&mut self, _enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        // La orden aplica el ajuste a todo el PHY: va el más alto de cada uno.
        let voltaje = ajustes.iter().map(|a| a.voltaje).max().unwrap_or(0).min(3);
        let enfasis = ajustes.iter().map(|a| a.preenfasis).max().unwrap_or(0).min(3);
        let tope = |v: u8, bit: u8| if v == 3 { bit } else { 0 };
        let valor = voltaje | tope(voltaje, 0x04) | enfasis << 3 | tope(enfasis, 0x20);
        self.tx(accion_tx::VOLTAJE, valor)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.tx(accion_tx::APAGAR, 0)
    }
}
