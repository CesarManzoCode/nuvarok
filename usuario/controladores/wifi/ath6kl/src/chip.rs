//! El AR600x: arranque por BMI, HTC, y la familia `wifi` en reparto `Firmware`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::espera;
use controlador::fallo::Causa;
use controlador::familias::{Comun, Reanudacion};
use controlador::familias::wifi::{
    Ahorro, Akm, Baliza, Banda, Buscar, CabeceraClave, CanalChip, Capacidades, CapacidadesBanda, Cifrado, Clave, Combinacion,
    Conectar, ControladorWifi, Enlace, Envio, ErrorTx, Evento, Formato, Interfaz, Mac, Modo, Novedades, PuntoFirmware, Reparto,
    Trama, UsoClave, descarga, sabe,
};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo};
use qualcomm_wifi::bmi::{self, CanalBmi};
use qualcomm_wifi::htc::{self, Htc};
use qualcomm_wifi::le::{o16, o32};

use crate::hw::{self, Hw, Imagenes, OBJETIVO_AR6003, OBJETIVO_AR6004};
use crate::sdio::Sdio;
use crate::usb::Usb;
use crate::wmi::{self, Aviso};

pub const AVISO_SDIO: u32 = 0;
pub const AVISO_RETIRO: u32 = 1;
/// De aquí en adelante, las lecturas USB en vuelo.
pub const AVISO_USB_BASE: u32 = 8;

/// Cómo se le habla al chip por su bus.
pub trait Transporte: CanalBmi + Send {
    fn bus(&self) -> &'static str;
    /// Deja listo el camino de HTC (tras `BMI_DONE`).
    fn preparar_htc(&mut self) -> Result<(), Fallo>;
    fn enviar(&mut self, servicio: u16, mensaje: &[u8]) -> Result<(), Fallo>;
    /// Lo que trajo el aviso `numero`.
    fn recibir(&mut self, numero: u32, id: u64) -> Result<Vec<Vec<u8>>, Fallo>;
    /// Espera mensajes, para el arranque.
    fn esperar(&mut self, plazo_ms: u32) -> Result<Vec<Vec<u8>>, Fallo>;
    /// Escribe un registro del chip por la ventana de diagnóstico.
    fn escribir_diag(&mut self, direccion: u32, valor: u32) -> Result<(), Fallo>;
    fn detener(&mut self);
    fn ausente(&self) -> bool;
}

// El mapa de la memoria del chip.
const BASE_HI_6003: u32 = 0x0054_0600;
const BASE_HI_6004: u32 = 0x0040_0800;
const RTC: u32 = 0x4000;
const BUZON: u32 = 0x1_8000;
const GPIO: u32 = 0x1_4000;
const RELOJ_CPU: u32 = RTC + 0x20;
const SUENO: u32 = RTC + 0xc4;
const CALIBRACION_LPO: u32 = RTC + 0xe0;
const BORRADOR: u32 = BUZON + 0xc0;
const PLL_ANALOGICO: u32 = 0x1_c284;
const CONTROL_REINICIO: u32 = 0x4000;
const REINICIO_FRIO: u32 = 0x100;

// Los campos de «host interest».
const HI_HOST_INTEREST: u32 = 0x00;
const HI_OPCIONES: u32 = 0x10;
const HI_SERIE: u32 = 0x14;
const HI_LISTA_PARCHES: u32 = 0x18;
const HI_ARRANQUE: u32 = 0x1c;
const HI_PLACA: u32 = 0x54;
const HI_PLACA_LISTA: u32 = 0x58;
const HI_RAM_RESERVADA: u32 = 0x68;
const HI_BLOQUE_MBOX: u32 = 0x6c;
const HI_CESION_ISR: u32 = 0x74;
const HI_RELOJ: u32 = 0x78;
const HI_PATA_UART: u32 = 0x80;
const HI_PLACA_EXT: u32 = 0xac;
const HI_PLACA_EXT_CFG: u32 = 0xb0;

const VERSION_HTC: u32 = 2;
const VERSION_ABI: u32 = 1;
/// Intentos de reordenamiento por categoría (TID).
const TIDS: usize = 8;

#[derive(Default)]
struct Reorden {
    activo: bool,
    inicio: u16,
    ventana: u16,
    /// Lo que espera a que llegue lo anterior, con su número.
    guardadas: VecDeque<(u16, Vec<Trama>)>,
    /// Segundos sin avanzar.
    quieto: u8,
}

impl Reorden {
    fn distancia(&self, n: u16) -> u16 {
        n.wrapping_sub(self.inicio) & 0xfff
    }

    /// Entrega lo que ya quedó en orden desde `inicio`.
    fn soltar(&mut self, salida: &mut Vec<Trama>) {
        while self.guardadas.front().is_some_and(|g| g.0 == self.inicio) {
            if let Some((_, t)) = self.guardadas.pop_front() {
                salida.extend(t);
            }
            self.inicio = (self.inicio + 1) & 0xfff;
            self.quieto = 0;
        }
    }

    fn vaciar(&mut self, salida: &mut Vec<Trama>) {
        while let Some((n, t)) = self.guardadas.pop_front() {
            salida.extend(t);
            self.inicio = n.wrapping_add(1) & 0xfff;
        }
    }

    fn meter(&mut self, n: u16, tramas: Vec<Trama>, salida: &mut Vec<Trama>) {
        if !self.activo {
            salida.extend(tramas);
            return;
        }
        let d = self.distancia(n);
        if d >= 0x800 {
            return; // Vieja.
        }
        if d >= self.ventana {
            // La ventana avanza: sale lo que quede detrás.
            let nuevo = n.wrapping_sub(self.ventana - 1) & 0xfff;
            while self.guardadas.front().is_some_and(|g| self.distancia(g.0) < self.distancia(nuevo)) {
                if let Some((_, t)) = self.guardadas.pop_front() {
                    salida.extend(t);
                }
            }
            self.inicio = nuevo;
        }
        let d = self.distancia(n);
        let lugar = self.guardadas.iter().position(|g| self.distancia(g.0) >= d);
        match lugar {
            Some(i) if self.guardadas[i].0 == n => {} // Repetida.
            Some(i) => self.guardadas.insert(i, (n, tramas)),
            None => self.guardadas.push_back((n, tramas)),
        }
        self.soltar(salida);
    }
}

pub struct Ath6kl {
    t: Box<dyn Transporte>,
    htc: Htc,
    hw: Hw,
    mac: Mac,
    fases: u8,
    version_fw: String,
    capacidades_fw: u64,
    extremo_control: u8,
    /// Los de datos, por `Acceso`.
    extremos_datos: [u8; 4],
    diario: Diario,
    interfaz: Option<Interfaz>,
    /// Lo pendiente que salió esperando una contestación.
    pendientes: Novedades,
    conectando: bool,
    conectado: Option<Mac>,
    buscando: bool,
    wep: Option<(u8, Vec<u8>)>,
    reorden: [Reorden; TIDS],
    contadores_tx: u64,
    contadores_rx: u64,
    errores: u64,
    listo: bool,
    fuera: bool,
}

impl Ath6kl {
    pub fn nuevo(contexto: Contexto) -> Result<Ath6kl, Fallo> {
        let Contexto { nombre, aparato, avisos, firmware, mut diario, .. } = contexto;
        let mut t: Box<dyn Transporte> = match aparato {
            AparatoModulo::Usb(u) => Box::new(Usb::nuevo(u, avisos.duplicar()?)?),
            AparatoModulo::Sdio(s) => Box::new(Sdio::nuevo(s, &avisos)?),
            otro => {
                return Err(Fallo::nuevo(Causa::Argumento, format!("{}: ath6kl no maneja aparatos de {}", nombre, otro.bus())));
            }
        };
        let info = bmi::info(&mut *t).map_err(|e| e.en("al preguntarle a la ROM quién es"))?;
        if info.tipo != OBJETIVO_AR6003 && info.tipo != OBJETIVO_AR6004 {
            return Err(Fallo::no_soportado(&format!("el chip de tipo {} (versión {:#010x})", info.tipo, info.version)));
        }
        let mut hw = hw::por_version(info.version)
            .ok_or_else(|| Fallo::no_soportado(&format!("la versión {:#010x} de AR600x", info.version)))?;
        diario.anotar(format!("{} por {}, ROM {:#010x}", hw.nombre, t.bus(), info.version));
        let imagenes = Imagenes::cargar(&firmware, &mut hw, &mut diario)?;
        diario.anotar(format!("firmware {} ({}), placa de {} bytes", imagenes.archivo, imagenes.version, imagenes.placa.len()));
        let mut yo = Ath6kl {
            t,
            htc: Htc::nuevo(true),
            hw,
            mac: [0; 6],
            fases: 0,
            version_fw: imagenes.version.clone(),
            capacidades_fw: imagenes.capacidades,
            extremo_control: 0,
            extremos_datos: [0; 4],
            diario,
            interfaz: None,
            pendientes: Novedades::default(),
            conectando: false,
            conectado: None,
            buscando: false,
            wep: None,
            reorden: core::array::from_fn(|_| Reorden::default()),
            contadores_tx: 0,
            contadores_rx: 0,
            errores: 0,
            listo: false,
            fuera: false,
        };
        // Si algo falla, `Drop` reinicia el chip y lo deja en su ROM.
        yo.configurar(info.tipo)?;
        yo.subir(info.tipo, &imagenes)?;
        yo.arrancar_htc()?;
        Ok(yo)
    }

    fn hi(&self, tipo: u32, campo: u32) -> u32 {
        campo + if tipo == OBJETIVO_AR6003 { BASE_HI_6003 } else { BASE_HI_6004 }
    }

    fn escribir_hi(&mut self, tipo: u32, campo: u32, v: u32) -> Result<(), Fallo> {
        let d = self.hi(tipo, campo);
        bmi::escribir32(&mut *self.t, d, v).map_err(|e| e.en(&format!("al escribir el campo {:#x} de «host interest»", campo)))
    }

    fn leer_hi(&mut self, tipo: u32, campo: u32) -> Result<u32, Fallo> {
        let d = self.hi(tipo, campo);
        bmi::leer32(&mut *self.t, d).map_err(|e| e.en(&format!("al leer el campo {:#x} de «host interest»", campo)))
    }

    /// Lo que el firmware lee al arrancar: modo de la interfaz y parámetros.
    fn configurar(&mut self, tipo: u32) -> Result<(), Fallo> {
        self.escribir_hi(tipo, HI_SERIE, 0)?;
        self.escribir_hi(tipo, HI_HOST_INTEREST, VERSION_HTC)?;
        let mut op = self.leer_hi(tipo, HI_OPCIONES)?;
        // Una interfaz, en modo estación (1 en los bits de modo).
        op |= 1 << 9;
        op |= 1 << 12;
        if self.capacidades_fw & (1 << hw::cap::P2P_DUPLEX) != 0 {
            op |= 1 << 0x14;
        }
        self.escribir_hi(tipo, HI_OPCIONES, op)?;
        if tipo == OBJETIVO_AR6003 || self.hw.version == 0x31c8_088a || self.hw.version == 0x31c8_09f8 {
            self.escribir_hi(tipo, HI_PLACA_EXT, self.hw.placa_extendida)?;
            self.escribir_hi(tipo, HI_RAM_RESERVADA, self.hw.ram_reservada)?;
        }
        let bloque = if self.t.bus() == "SDIO" { 128 } else { 16 };
        self.escribir_hi(tipo, HI_BLOQUE_MBOX, bloque)?;
        self.escribir_hi(tipo, HI_CESION_ISR, 99)?;
        self.escribir_hi(tipo, HI_PATA_UART, self.hw.pata_uart)?;
        if self.hw.reloj_hz != 0 {
            self.escribir_hi(tipo, HI_RELOJ, self.hw.reloj_hz)?;
        }
        Ok(())
    }

    fn subir(&mut self, tipo: u32, im: &Imagenes) -> Result<(), Fallo> {
        let opciones = bmi::leer_soc(&mut *self.t, BORRADOR)?;
        bmi::escribir_soc(&mut *self.t, BORRADOR, opciones | 0x8)?;
        let sueno = bmi::leer_soc(&mut *self.t, SUENO)?;
        bmi::escribir_soc(&mut *self.t, SUENO, sueno | 1)?;
        if tipo == OBJETIVO_AR6003 {
            bmi::escribir_soc(&mut *self.t, PLL_ANALOGICO, 0xf910_4001)?;
            bmi::escribir_soc(&mut *self.t, RELOJ_CPU, 1)?;
        }
        bmi::escribir_soc(&mut *self.t, CALIBRACION_LPO, 1 << 20)?;
        if self.hw.error_crc {
            bmi::escribir_soc(&mut *self.t, GPIO + 0x4c, 0x28)?;
            for pata in [0x50, 0x54, 0x58, 0x5c] {
                bmi::escribir_soc(&mut *self.t, GPIO + pata, 0x20)?;
            }
        }
        self.subir_placa(tipo, &im.placa)?;
        let mut arranque = self.hw.arranque;
        if let Some(otp) = &im.otp {
            bmi::subir_comprimido(&mut *self.t, self.hw.carga, otp).map_err(|e| e.en("al subir el OTP"))?;
            let de_la_rom = self.leer_hi(tipo, HI_ARRANQUE)?;
            if arranque == 0 {
                arranque = de_la_rom;
            }
            let r = bmi::ejecutar(&mut *self.t, arranque, 0).map_err(|e| e.en("al ejecutar el OTP"))?;
            self.diario.anotar(format!("el OTP contestó {:#x}", r));
        }
        bmi::subir_comprimido(&mut *self.t, self.hw.carga, &im.firmware).map_err(|e| e.en("al subir el firmware"))?;
        if tipo != OBJETIVO_AR6004 && arranque != 0 {
            bmi::fijar_arranque(&mut *self.t, arranque)?;
        }
        if let Some(parche) = &im.parche {
            bmi::escribir_memoria(&mut *self.t, self.hw.parche_datos, parche).map_err(|e| e.en("al subir el parche de datos"))?;
            self.escribir_hi(tipo, HI_LISTA_PARCHES, self.hw.parche_datos)?;
        }
        bmi::escribir_soc(&mut *self.t, SUENO, sueno)?;
        bmi::escribir_soc(&mut *self.t, BORRADOR, opciones | 0x20)?;
        Ok(())
    }

    fn subir_placa(&mut self, tipo: u32, placa: &[u8]) -> Result<(), Fallo> {
        let direccion = if self.hw.dato_placa != 0 {
            self.escribir_hi(tipo, HI_PLACA, self.hw.dato_placa)?;
            self.hw.dato_placa
        } else {
            self.leer_hi(tipo, HI_PLACA)?
        };
        let extendida = self.leer_hi(tipo, HI_PLACA_EXT)?;
        let (base, mut ext) = if tipo == OBJETIVO_AR6003 { (0x400, 0x300) } else { (0x1800, 0) };
        if tipo == OBJETIVO_AR6003 && placa.len() > base + ext {
            ext = 0x400;
        }
        if extendida != 0 && ext != 0 && placa.len() == base + ext {
            bmi::escribir_memoria(&mut *self.t, extendida, &placa[base..])?;
            self.escribir_hi(tipo, HI_PLACA_EXT_CFG, (ext as u32) << 16 | 1)?;
        }
        let Some(datos) = placa.get(..base) else {
            return Err(Fallo::protocolo(format!("el dato de placa tiene {} bytes y hacen falta {}", placa.len(), base)));
        };
        bmi::escribir_memoria(&mut *self.t, direccion, datos).map_err(|e| e.en("al subir el dato de placa"))?;
        let lista = if self.hw.version == 0x31c8_088a || self.hw.version == 0x31c8_09f8 { base as u32 } else { 1 };
        self.escribir_hi(tipo, HI_PLACA_LISTA, lista)
    }

    /// Deja el BMI, conecta los servicios HTC y espera el WMI.
    fn arrancar_htc(&mut self) -> Result<(), Fallo> {
        bmi::terminar(&mut *self.t).map_err(|e| e.en("al arrancar el firmware"))?;
        self.t.preparar_htc()?;
        let listo = self.esperar_control(1000, |d| d.len() >= 8 && o16(d, 0) == 1)?;
        self.htc.leer_listo(&listo)?;
        let extendido = listo.len() >= 10 && listo[8] >= 1;
        let total = self.htc.listo.creditos;
        let max = 1536u16.div_ceil(self.htc.listo.largo_credito.max(1));
        let vi = (total / 4).max(1);
        let vo = (total.saturating_sub(vi) / 4).max(1);
        let resto = total.saturating_sub(vi + vo);
        let Some(be) = resto.checked_sub(max.saturating_mul(2)).filter(|&b| b > 0) else {
            return Err(Fallo::protocolo(format!("el firmware ofrece {} créditos: no alcanzan", total)));
        };
        let repartos = [
            (htc::SERVICIO_WMI_CONTROL, max),
            (htc::SERVICIO_WMI_DATOS_BE, be),
            (htc::SERVICIO_WMI_DATOS_BK, max),
            (htc::SERVICIO_WMI_DATOS_VI, vi),
            (htc::SERVICIO_WMI_DATOS_VO, vo),
        ];
        for (i, &(servicio, creditos)) in repartos.iter().enumerate() {
            let m = self.htc.pedir_servicio(servicio, creditos, false)?;
            self.t.enviar(htc::SERVICIO_WMI_CONTROL, &m)?;
            let r = self.esperar_control(1000, |d| d.len() >= 8 && o16(d, 0) == 3 && o16(d, 2) == servicio)?;
            let extremo = self.htc.leer_conectado(&r, servicio, creditos)?;
            match i {
                0 => self.extremo_control = extremo,
                // `Acceso`: fondo, normal, video, voz.
                1 => self.extremos_datos[1] = extremo,
                2 => self.extremos_datos[0] = extremo,
                3 => self.extremos_datos[2] = extremo,
                _ => self.extremos_datos[3] = extremo,
            }
        }
        let m = self.htc.completar(extendido, 0)?;
        self.t.enviar(htc::SERVICIO_WMI_CONTROL, &m)?;
        let control = self.extremo_control;
        let mut error = None;
        let mut novedades = Novedades::default();
        espera::hasta(2_000_000, || {
            match self.t.esperar(100) {
                Ok(mensajes) => {
                    for m in mensajes {
                        if let Err(e) = self.repartir(&m, &mut novedades) {
                            error = Some(e);
                        }
                    }
                }
                Err(f) if f.causa == Causa::PlazoVencido => {}
                Err(f) => error = Some(f),
            }
            self.listo || error.is_some()
        });
        self.pendientes = novedades;
        if let Some(e) = error {
            return Err(e.en("esperando al WMI"));
        }
        if !self.listo {
            return Err(Fallo::plazo(&format!("el firmware no anunció su WMI (extremo {})", control)));
        }
        // Tramas 802.3 y sin desfragmentar en el equipo.
        self.mandar(wmi::MARCO_RX, &[0, 0, 0, 0])?;
        self.mandar(wmi::MODO_ENERGIA, &[wmi::RENDIR])?;
        Ok(())
    }

    /// El primer mensaje del extremo de control que cumpla `sirve`.
    fn esperar_control(&mut self, plazo_ms: u32, sirve: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, Fallo> {
        for _ in 0..8 {
            for m in self.t.esperar(plazo_ms)? {
                if let Some(r) = self.htc.recibir(&m)? {
                    if r.extremo == 0 && sirve(r.datos) {
                        return Ok(r.datos.to_vec());
                    }
                }
            }
        }
        Err(Fallo::plazo("la contestación de HTC"))
    }

    fn mandar_en(&mut self, extremo: u8, datos: &[u8]) -> Result<(), Fallo> {
        let servicio = self.htc.extremo(extremo).map_or(htc::SERVICIO_WMI_CONTROL, |e| e.servicio);
        let m = self.htc.armar(extremo, datos, false)?;
        self.t.enviar(servicio, &m)
    }

    /// Una orden WMI; si no hay créditos, espera a que el firmware los devuelva.
    fn mandar(&mut self, id: u16, cuerpo: &[u8]) -> Result<(), Fallo> {
        if self.fuera {
            return Err(Fallo::nuevo(Causa::Suspendido, "el AR600x está detenido"));
        }
        let m = wmi::orden(id, self.interfaz.map_or(0, |i| i.id), cuerpo);
        let extremo = self.extremo_control;
        for _ in 0..20 {
            match self.mandar_en(extremo, &m) {
                Err(f) if f.causa == Causa::Lleno => {
                    let mut novedades = core::mem::take(&mut self.pendientes);
                    if let Ok(mensajes) = self.t.esperar(50) {
                        for x in mensajes {
                            self.repartir(&x, &mut novedades)?;
                        }
                    }
                    self.pendientes = novedades;
                }
                r => return r.map_err(|e| e.en(&format!("orden WMI {:#x}", id))),
            }
        }
        Err(Fallo::plazo(&format!("créditos para la orden WMI {:#x}", id)))
    }

    /// Un mensaje HTC recibido: aviso WMI o datos.
    fn repartir(&mut self, m: &[u8], n: &mut Novedades) -> Result<(), Fallo> {
        let antes: Vec<u16> = self.extremos_datos.iter().map(|&e| self.htc.extremo(e).map_or(0, |x| x.creditos)).collect();
        let recibido = self.htc.recibir(m)?;
        for (i, (&e, c)) in self.extremos_datos.iter().zip(antes).enumerate() {
            if self.htc.extremo(e).is_some_and(|x| x.creditos > c) {
                n.hay_lugar |= 1 << i;
            }
        }
        let Some(r) = recibido else { return Ok(()) };
        if r.extremo == self.extremo_control && self.extremo_control != 0 {
            self.aviso(r.datos, n);
        } else if r.extremo != 0 {
            self.datos(r.datos, n);
        }
        Ok(())
    }

    fn aviso(&mut self, d: &[u8], n: &mut Novedades) {
        let punto = self.interfaz.is_some_and(|i| i.modo == Modo::PuntoAcceso);
        let propia = self.mac;
        let id = self.interfaz.map_or(0, |i| i.id);
        let Some((_, aviso)) = wmi::leer(d, |_| punto, &propia) else { return };
        match aviso {
            Aviso::Listo { version, abi, mac, fases } => {
                self.mac = mac;
                self.fases = fases;
                self.listo = abi == VERSION_ABI;
                if abi != VERSION_ABI {
                    self.diario.avisar(format!("el firmware {:#x} habla la ABI {} y se espera la {}", version, abi, VERSION_ABI));
                }
            }
            Aviso::Conectada { mhz, bssid, pedido, respuesta, .. } => {
                self.conectando = false;
                self.conectado = Some(bssid);
                n.eventos.push(Evento::Conectada {
                    interfaz: id,
                    estado: 0,
                    bssid,
                    mhz,
                    // Sin la capacidad y el intervalo, o el estado y el AID.
                    pedidos: pedido.get(4..).unwrap_or(&[]).to_vec(),
                    respuesta: respuesta.get(6..).unwrap_or(&[]).to_vec(),
                    autorizada: false,
                    itinerancia: false,
                });
            }
            Aviso::Entra { mac, pedido, .. } => {
                if mac != self.mac {
                    n.eventos.push(Evento::EstacionEntra { interfaz: id, mac, elementos: pedido.get(4..).unwrap_or(&[]).to_vec() });
                }
            }
            Aviso::Desconectada { estado, bssid, motivo, elementos } => {
                if punto {
                    if bssid != self.mac {
                        n.eventos.push(Evento::EstacionSale { interfaz: id, mac: bssid, motivo: estado });
                    }
                } else if self.conectando {
                    // El firmware reintenta solo hasta rendirse.
                    if motivo != wmi::MOTIVO_PEDIDO {
                        self.conectando = false;
                        n.eventos.push(Evento::Conectada {
                            interfaz: id,
                            estado: estado.max(1),
                            bssid,
                            mhz: 0,
                            pedidos: Vec::new(),
                            respuesta: Vec::new(),
                            autorizada: false,
                            itinerancia: false,
                        });
                    }
                } else if self.conectado.take().is_some() {
                    for r in &mut self.reorden {
                        *r = Reorden::default();
                    }
                    n.eventos.push(Evento::Desconectada {
                        interfaz: id,
                        motivo: estado,
                        del_punto: motivo != wmi::MOTIVO_PEDIDO,
                        elementos: elementos.to_vec(),
                    });
                }
            }
            Aviso::Bss { mhz, baliza, snr, bssid, cuerpo } => {
                let mut t = Vec::with_capacity(24 + cuerpo.len());
                t.extend_from_slice(&[if baliza { 0x80 } else { 0x50 }, 0, 0, 0]);
                t.extend_from_slice(&[0xff; 6]);
                t.extend_from_slice(&bssid);
                t.extend_from_slice(&bssid);
                t.extend_from_slice(&[0, 0]);
                t.extend_from_slice(cuerpo);
                n.tramas.push(Trama {
                    datos: t,
                    interfaz: Some(id),
                    mhz,
                    // El firmware da la relación señal-ruido sobre -95 dBm.
                    senal: (i16::from(snr) - 95).clamp(-127, 0) as i8,
                    ..Trama::default()
                });
            }
            Aviso::FinBusqueda { estado } => {
                if core::mem::replace(&mut self.buscando, false) {
                    n.eventos.push(Evento::FinBusqueda { interfaz: id, cancelada: estado != 0 });
                }
            }
            Aviso::MicTkip { grupo } => {
                n.eventos.push(Evento::FalloMichael { interfaz: id, mac: self.conectado.unwrap_or_default(), grupo });
            }
            Aviso::Error { orden, codigo } => {
                self.errores += 1;
                self.diario.avisar(format!("el firmware rechazó la orden {:#x} (error {})", orden, codigo));
            }
            Aviso::Region { codigo } => self.diario.anotar(format!("región del firmware: {:#010x}", codigo)),
            Aviso::AbreBa { tid, ventana, inicio, estado } => {
                if let Some(r) = self.reorden.get_mut(usize::from(tid)).filter(|_| estado == 0) {
                    r.vaciar(&mut n.tramas);
                    *r = Reorden { activo: true, inicio: inicio & 0xfff, ventana: u16::from(ventana).clamp(1, 64), ..Reorden::default() };
                }
            }
            Aviso::CierraBa { tid } => {
                if let Some(r) = self.reorden.get_mut(usize::from(tid)) {
                    r.vaciar(&mut n.tramas);
                    r.activo = false;
                }
            }
            Aviso::Otro(_) => {}
        }
    }

    /// Una trama de datos: cabecera WMI y 802.3 con LLC, suelta o en A-MSDU.
    fn datos(&mut self, d: &[u8], n: &mut Novedades) {
        if d.len() < 6 {
            return;
        }
        let info = d[1];
        let info2 = o16(d, 2);
        let info3 = o16(d, 4);
        if info & 0x3 != 0 || (info >> 6) & 0x3 != 0 {
            return; // Ni de sincronía ni 802.11.
        }
        let tid = (info >> 2) & 0x7;
        let meta = (info2 >> 13) & 0x7;
        let relleno = usize::from(info3 >> 8);
        // Con `rx meta` 0 no hay metadatos.
        if meta != 0 {
            self.errores += 1;
            return;
        }
        let Some(resto) = d.get(6 + relleno..) else { return };
        let id = self.interfaz.map_or(0, |i| i.id);
        let trama = |datos: Vec<u8>| Trama { datos, formato: Formato::Ethernet, interfaz: Some(id), tid: Some(tid), ..Trama::default() };
        let mut tramas = Vec::new();
        if info2 & (1 << 12) != 0 {
            // A-MSDU: tras la cabecera externa, subtramas 802.3 alineadas a 4.
            let mut r = resto.get(14..).unwrap_or(&[]);
            while r.len() > 14 {
                let largo = usize::from(u16::from_be_bytes([r[12], r[13]]));
                let Some(sub) = r.get(..14 + largo) else { break };
                if let Some(e) = a_ethernet(sub) {
                    tramas.push(trama(e));
                }
                r = r.get((14 + largo).next_multiple_of(4)..).unwrap_or(&[]);
            }
        } else if let Some(e) = a_ethernet(resto) {
            tramas.push(trama(e));
        }
        if tramas.is_empty() {
            return;
        }
        self.contadores_rx += tramas.len() as u64;
        let destino_propio = tramas[0].datos.first().is_some_and(|b| b & 1 == 0);
        match self.reorden.get_mut(usize::from(tid)) {
            Some(r) if destino_propio => r.meter(info2 & 0xfff, tramas, &mut n.tramas),
            _ => n.tramas.extend(tramas),
        }
    }

    fn elementos_de(baliza: &Baliza) -> Vec<u8> {
        // Solo RSN y WPA: el resto de la baliza lo arma el firmware.
        let mut r = Vec::new();
        for parte in [baliza.cabeza.get(36..).unwrap_or(&[]), &baliza.cola[..]] {
            let mut i = 0;
            while let (Some(&id), Some(&l)) = (parte.get(i), parte.get(i + 1)) {
                let Some(e) = parte.get(i..i + 2 + usize::from(l)) else { break };
                if id == 48 || (id == 221 && e.get(2..6) == Some(&[0x00, 0x50, 0xf2, 0x01][..])) {
                    r.extend_from_slice(e);
                }
                i += e.len();
            }
        }
        r
    }

    fn modo_auth(akm: Option<Akm>) -> Result<u8, Fallo> {
        Ok(match akm {
            None => wmi::MODO_NINGUNO,
            Some(Akm::Psk) => wmi::MODO_WPA2_PSK,
            Some(Akm::WpaPsk) => wmi::MODO_WPA_PSK,
            Some(Akm::Dot1x) => wmi::MODO_WPA2,
            Some(Akm::WpaDot1x) => wmi::MODO_WPA,
            Some(a) => return Err(Fallo::no_soportado(&format!("el método de claves {:?} en el firmware del AR600x", a))),
        })
    }
}

fn cripto(c: Cifrado) -> Result<u8, Fallo> {
    match c {
        Cifrado::Wep40 | Cifrado::Wep104 => Ok(wmi::CRIPTO_WEP),
        Cifrado::Tkip => Ok(wmi::CRIPTO_TKIP),
        Cifrado::Ccmp128 => Ok(wmi::CRIPTO_AES),
        otro => Err(Fallo::no_soportado(&format!("el cifrado {:?} en el AR600x", otro))),
    }
}

/// De 802.3 con LLC/SNAP a Ethernet.
fn a_ethernet(d: &[u8]) -> Option<Vec<u8>> {
    let largo = usize::from(u16::from_be_bytes([*d.get(12)?, *d.get(13)?]));
    if largo >= 0x600 {
        return Some(d.to_vec()); // Ya es Ethernet.
    }
    if d.get(14..17) != Some(&[0xaa, 0xaa, 0x03][..]) {
        return None;
    }
    let tipo = d.get(20..22)?;
    let cuerpo = d.get(22..(14 + largo).min(d.len()))?;
    let mut r = Vec::with_capacity(14 + cuerpo.len());
    r.extend_from_slice(&d[..12]);
    r.extend_from_slice(tipo);
    r.extend_from_slice(cuerpo);
    Some(r)
}

/// De Ethernet a 802.3 con LLC/SNAP.
fn a_8023(e: &[u8]) -> Option<Vec<u8>> {
    let tipo = [*e.get(12)?, *e.get(13)?];
    if u16::from_be_bytes(tipo) < 0x600 {
        return Some(e.to_vec());
    }
    let cuerpo = e.get(14..)?;
    let mut r = Vec::with_capacity(22 + cuerpo.len());
    r.extend_from_slice(&e[..12]);
    r.extend_from_slice(&u16::try_from(cuerpo.len() + 8).ok()?.to_be_bytes());
    r.extend_from_slice(&[0xaa, 0xaa, 0x03, 0, 0, 0]);
    r.extend_from_slice(&tipo);
    r.extend_from_slice(cuerpo);
    Some(r)
}

impl Comun for Ath6kl {
    fn describir(&self) -> String {
        format!(
            "{} por {}\nfirmware {} (capacidades {:#x})\nMAC {:02x?}, fases {:#x}\ncréditos HTC: {} de {} bytes\nrecibidas {}, enviadas {}, errores {}",
            self.hw.nombre,
            self.t.bus(),
            self.version_fw,
            self.capacidades_fw,
            self.mac,
            self.fases,
            self.htc.listo.creditos,
            self.htc.listo.largo_credito,
            self.contadores_rx,
            self.contadores_tx,
            self.errores
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.t.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut r = Vec::new();
        if self.conectado.is_some() || self.conectando {
            match self.mandar(wmi::DESCONECTAR, &[]) {
                Ok(()) => r.push(String::from("desconectado antes de dormir")),
                Err(e) => r.push(format!("no se pudo desconectar: {}", e)),
            }
            self.conectado = None;
            self.conectando = false;
        }
        match self.reiniciar_chip() {
            Ok(()) => r.push(String::from("el AR600x queda reiniciado; al despertar se vuelve a cargar")),
            Err(e) => r.push(format!("{}", e)),
        }
        r
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Err(Fallo::nuevo(Causa::Suspendido, "el AR600x perdió su firmware al dormir: hay que tomarlo de nuevo"))
    }
}

impl Ath6kl {
    /// Deja el chip quieto y de vuelta en su ROM, para poder tomarlo de nuevo.
    fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        self.t.detener();
        self.fuera = true;
        self.t.escribir_diag(CONTROL_REINICIO, REINICIO_FRIO).map_err(|e| e.en("al reiniciar el AR600x"))
    }
}

impl Drop for Ath6kl {
    fn drop(&mut self) {
        if !self.fuera && !self.t.ausente() {
            let _ = self.mandar(wmi::DESCONECTAR, &[]);
            let _ = self.reiniciar_chip();
        }
    }
}

const CANALES_24: [u16; 13] = [2412, 2417, 2422, 2427, 2432, 2437, 2442, 2447, 2452, 2457, 2462, 2467, 2472];
const CANALES_5: [u16; 25] = [
    5180, 5200, 5220, 5240, 5260, 5280, 5300, 5320, 5500, 5520, 5540, 5560, 5580, 5600, 5620, 5640, 5660, 5680, 5700, 5720, 5745,
    5765, 5785, 5805, 5825,
];

fn banda(b: Banda, canales: &[u16], tasas: u16) -> CapacidadesBanda {
    CapacidadesBanda {
        banda: b,
        canales: canales.iter().map(|&mhz| CanalChip { mhz, potencia_max: 20, limites: 0 }).collect(),
        tasas,
        ..CapacidadesBanda::default()
    }
}

impl ControladorWifi for Ath6kl {
    fn chip(&self) -> String {
        format!("Atheros {} ({}, firmware {})", self.hw.nombre, self.t.bus(), self.version_fw)
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        let mut bandas = Vec::new();
        // Fases: 1, 4 = solo 5 GHz; 2, 5 = solo 2.4; 3, 6 = ambas.
        let (g2, g5) = match self.fases {
            0x1 | 0x4 => (false, true),
            0x2 | 0x5 => (true, false),
            _ => (true, true),
        };
        if g2 {
            bandas.push(banda(Banda::G2, &CANALES_24, 0xfff));
        }
        if g5 {
            bandas.push(banda(Banda::G5, &CANALES_5, 0xff0));
        }
        Capacidades {
            reparto: Reparto::Firmware,
            descarga: descarga::BUSQUEDA
                | descarga::TASA
                | descarga::REORDENA
                | descarga::NEGOCIA_BA
                | descarga::AHORRO
                | descarga::ETHERNET_TX
                | descarga::ETHERNET_RX
                | descarga::NUMERA
                | descarga::DUPLICADAS,
            sabe: sabe::PUNTO_ACCESO,
            bandas,
            cifrados: alloc::vec![Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128],
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 1, total: 1, canales: 1 }],
            antenas_tx: 1,
            antenas_rx: 1,
            nombres_por_busqueda: 15,
            extra_busqueda: 255,
            mtu_maximo: 1500,
            max_estaciones: 10,
            ..Capacidades::default()
        }
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.mandar(wmi::FILTRO_BSS, &wmi::filtro(wmi::FILTRO_NINGUNO))
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if let Some(i) = self.interfaz {
            self.quitar_interfaz(i.id)?;
        }
        Ok(())
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = core::mem::take(&mut self.pendientes);
        if numero == AVISO_RETIRO || self.fuera {
            return n;
        }
        match self.t.recibir(numero, paquete.datos[0]) {
            Ok(mensajes) => {
                for m in mensajes {
                    if let Err(e) = self.repartir(&m, &mut n) {
                        self.errores += 1;
                        self.diario.avisar(format!("mensaje del AR600x: {}", e));
                    }
                }
            }
            Err(e) => {
                if e.causa != Causa::Ausente && e.causa != Causa::Suspendido {
                    self.errores += 1;
                    self.diario.avisar(format!("al recibir: {}", e));
                }
            }
        }
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = core::mem::take(&mut self.pendientes);
        for r in &mut self.reorden {
            if !r.guardadas.is_empty() {
                r.quieto += 1;
                if r.quieto >= 1 {
                    r.vaciar(&mut n.tramas);
                    r.quieto = 0;
                }
            }
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.fuera {
            return Err(ErrorTx::Suspendido);
        }
        if envio.formato != Formato::Ethernet {
            return Err(ErrorTx::NoSoportado);
        }
        let cuerpo = a_8023(envio.datos).ok_or(ErrorTx::Medida)?;
        if cuerpo.len() > 1500 + 22 {
            return Err(ErrorTx::Medida);
        }
        let mut m = Vec::with_capacity(6 + cuerpo.len());
        let id = envio.interfaz & 0x0f;
        m.extend_from_slice(&[0, 0, 0, 0, id, 0]);
        m.extend_from_slice(&cuerpo);
        // Sin flujos WMM creados, todo va por la cola normal.
        let extremo = self.extremos_datos[1];
        match self.mandar_en(extremo, &m) {
            Ok(()) => {
                self.contadores_tx += 1;
                Ok(())
            }
            Err(e) if e.causa == Causa::Lleno => Err(ErrorTx::ColaLlena),
            Err(e) if e.causa == Causa::Ausente => Err(ErrorTx::Ausente),
            Err(e) => {
                self.errores += 1;
                self.diario.avisar(format!("al enviar: {}", e));
                Err(ErrorTx::Ausente)
            }
        }
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        if interfaz.modo == Modo::Monitor {
            return Err(Fallo::no_soportado("el modo monitor en el AR600x"));
        }
        if self.interfaz.is_some_and(|i| i.id != interfaz.id) {
            return Err(Fallo::no_soportado("más de una interfaz en el AR600x"));
        }
        self.interfaz = Some(*interfaz);
        Ok(())
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        if self.interfaz.is_some_and(|i| i.id == id) {
            if self.conectado.is_some() || self.conectando {
                self.mandar(wmi::DESCONECTAR, &[])?;
            }
            self.conectado = None;
            self.conectando = false;
            self.interfaz = None;
        }
        Ok(())
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        for (i, nombre) in que.nombres.iter().take(15).enumerate() {
            let modo = if nombre.is_empty() { wmi::NOMBRE_CUALQUIERA } else { wmi::NOMBRE_DADO };
            self.mandar(wmi::NOMBRE_SONDEADO, &wmi::nombre_sondeado(i as u8 + 1, modo, nombre))?;
        }
        self.mandar(wmi::FILTRO_BSS, &wmi::filtro(wmi::FILTRO_TODOS))?;
        let canales: Vec<u16> = que.canales.iter().map(|c| c.0).collect();
        // El firmware admite hasta 32 canales por orden: con más, barre todos.
        let lista: &[u16] = if canales.len() > 32 { &[] } else { &canales };
        self.mandar(wmi::BUSCAR, &wmi::buscar(que.suave, u32::from(que.activa_ms), lista))?;
        self.buscando = true;
        Ok(())
    }

    fn conectar(&mut self, que: &Conectar) -> Result<(), Fallo> {
        let s = que.seguridad;
        let modo = Ath6kl::modo_auth(s.akm)?;
        let (pareja, grupo, auth) = match (s.pareja, s.grupo, &que.wep) {
            (Some(p), Some(g), _) => (cripto(p)?, cripto(g)?, wmi::AUTH_ABIERTA),
            (_, _, Some(_)) => {
                let a = if que.clave_compartida { wmi::AUTH_COMPARTIDA } else { wmi::AUTH_ABIERTA };
                (wmi::CRIPTO_WEP, wmi::CRIPTO_WEP, a)
            }
            _ => (wmi::CRIPTO_NINGUNA, wmi::CRIPTO_NINGUNA, wmi::AUTH_ABIERTA),
        };
        if let Some((indice, clave)) = &que.wep {
            self.wep = Some((*indice, clave.clone()));
            let m = wmi::clave(*indice, wmi::CRIPTO_WEP, wmi::USO_GRUPO | wmi::USO_ENVIO, clave, 0, &[0; 6]);
            self.mandar(wmi::PONER_CLAVE, &m)?;
        }
        // RSN y WPA los arma el firmware; los demás van como se piden.
        let mut extra = Vec::new();
        let mut i = 0;
        while let (Some(&id), Some(&l)) = (que.elementos.get(i), que.elementos.get(i + 1)) {
            let Some(e) = que.elementos.get(i..i + 2 + usize::from(l)) else { break };
            if !(id == 48 || (id == 221 && e.get(2..6) == Some(&[0x00, 0x50, 0xf2, 0x01][..]))) {
                extra.extend_from_slice(e);
            }
            i += e.len();
        }
        self.mandar(wmi::ELEMENTOS_APP, &wmi::elementos_app(wmi::TRAMA_PEDIDO_ASOCIACION, &extra))?;
        self.mandar(wmi::NOMBRE_SONDEADO, &wmi::nombre_sondeado(0, wmi::NOMBRE_DADO, &que.ssid))?;
        self.mandar(wmi::FILTRO_BSS, &wmi::filtro(wmi::FILTRO_SONDEADOS))?;
        let largo = |c: u8| if c == wmi::CRIPTO_WEP { que.wep.as_ref().map_or(0, |w| w.1.len() as u8) } else { 0 };
        let perfil = wmi::Perfil {
            tipo_red: wmi::RED_INFRAESTRUCTURA,
            auth_80211: auth,
            modo,
            pareja,
            largo_pareja: largo(pareja),
            grupo,
            largo_grupo: largo(grupo),
            ssid: &que.ssid,
            mhz: que.mhz,
            bssid: que.bssid,
            banderas: 0,
        };
        self.mandar(wmi::CONECTAR, &wmi::conectar(&perfil))?;
        self.conectando = true;
        Ok(())
    }

    fn desconectar(&mut self, _interfaz: u8, _motivo: u16) -> Result<(), Fallo> {
        self.conectando = false;
        self.mandar(wmi::DESCONECTAR, &[])
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        let tipo = cripto(clave.cifrado)?;
        if clave.indice > 3 {
            return Err(Fallo::no_soportado("claves de gestión en el AR600x"));
        }
        let (uso, mac) = match clave.estacion {
            Some(_) => (wmi::USO_PAREJA, self.conectado.unwrap_or_default()),
            None => (wmi::USO_GRUPO | if clave.para_enviar && tipo == wmi::CRIPTO_WEP { wmi::USO_ENVIO } else { 0 }, [0; 6]),
        };
        let m = wmi::clave(clave.indice, tipo, uso, &clave.clave, clave.rsc, &mac);
        self.mandar(wmi::PONER_CLAVE, &m)?;
        Ok(UsoClave { cabecera: CabeceraClave::Chip, hueco_final: false, michael_equipo: false, gestion_equipo: false })
    }

    fn quitar_clave(&mut self, _interfaz: u8, _estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.mandar(wmi::QUITAR_CLAVE, &[indice])
    }

    fn autorizar(&mut self, _interfaz: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        if self.interfaz.is_some_and(|i| i.modo == Modo::PuntoAcceso) {
            let que = if si { wmi::MLME_AUTORIZAR } else { wmi::MLME_DESAUTORIZAR };
            return self.mandar(wmi::MLME_PUNTO, &wmi::mlme(&mac, 0, que));
        }
        // Como estación el firmware pasa los datos apenas tiene las claves.
        Ok(())
    }

    fn pmksa(&mut self, _interfaz: u8, bssid: Mac, pmkid: [u8; 16], pmk: Option<&[u8]>) -> Result<(), Fallo> {
        self.mandar(wmi::PMKID, &wmi::pmkid(&bssid, pmk.map(|_| &pmkid)))
    }

    fn punto_firmware(&mut self, _interfaz: u8, que: Option<&PuntoFirmware>) -> Result<(), Fallo> {
        let Some(p) = que else {
            return self.mandar(wmi::DESCONECTAR, &[]);
        };
        let s = p.seguridad;
        let modo = Ath6kl::modo_auth(s.akm)?;
        let (pareja, grupo) = match (s.pareja, s.grupo) {
            (Some(a), Some(b)) => (cripto(a)?, cripto(b)?),
            _ => (wmi::CRIPTO_NINGUNA, wmi::CRIPTO_NINGUNA),
        };
        let elementos = Ath6kl::elementos_de(&p.baliza);
        self.mandar(wmi::ELEMENTOS_APP, &wmi::elementos_app(wmi::TRAMA_BALIZA, &elementos))?;
        self.mandar(wmi::ELEMENTOS_APP, &wmi::elementos_app(wmi::TRAMA_RESPUESTA_SONDA, &elementos))?;
        let perfil = wmi::Perfil {
            tipo_red: wmi::RED_PUNTO,
            auth_80211: wmi::AUTH_ABIERTA,
            modo,
            pareja,
            largo_pareja: 0,
            grupo,
            largo_grupo: 0,
            ssid: &p.ssid,
            mhz: p.canal.primario,
            bssid: self.mac,
            banderas: 0,
        };
        self.mandar(wmi::CONFIRMAR_PUNTO, &wmi::conectar(&perfil))
    }

    fn expulsar(&mut self, _interfaz: u8, mac: Mac, motivo: u16) -> Result<(), Fallo> {
        self.mandar(wmi::MLME_PUNTO, &wmi::mlme(&mac, motivo, wmi::MLME_DESAUTENTICAR))
    }

    fn configurar_enlace(&mut self, _interfaz: u8, _enlace: &Enlace, _cambios: u32) -> Result<(), Fallo> {
        // La asociación es del firmware.
        Ok(())
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.mandar(wmi::POTENCIA, &[dbm.max(0) as u8])
    }

    fn ahorro(&mut self, _interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.mandar(wmi::MODO_ENERGIA, &[if como.activo { wmi::AHORRAR } else { wmi::RENDIR }])
    }
}
