//! ath10k como radio de la familia `wifi`, por PCIe, USB o SDIO: el arranque
//! del firmware, las órdenes por WMI y lo que llega del chip.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::wifi::{
    Ahorro, Ancho, Baliza, Banda, Buscar, CanalChip, CanalPermitido, Canal, CapacidadesBanda, Capacidades, Cifrado, Combinacion, Contadores,
    Edca, Enlace, ErrorTx, Mac, Modo, Ocupacion, Reanudacion, Region, Reparto, Trama, descarga, limite, mhz_de, recibida, sabe,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Fallo, Firmware, espera};
use qualcomm_wifi::bmi::{self, CanalBmi};
use qualcomm_wifi::htc::{Htc, SERVICIO_HTT, SERVICIO_WMI_CONTROL};
use qualcomm_wifi::le::{Armado, o16, o32};
use qualcomm_wifi::mac::{Asociacion, Instalacion, Radio, Suceso};

use crate::bus::{Cola, Medio};
use crate::fw::{self, Arrancado, Imagen, WMI_10_2_4, WMI_10_4, WMI_TLV, rasgo};
use crate::htt::{AvisoHtt, Htt, TRAMA_GESTION, TRAMA_NATIVA};
use crate::htt_alta::Alta;
use crate::hw::{Familia, Hw};
use crate::pci::HI;
use crate::wmi::{
    Asociado, Aviso, Busqueda, CanalFw, Dialecto, Orden, Recursos, Servicio, TIPO_AP, TIPO_ESTACION, TIPO_MONITOR, canal_bandera, modo_fisico,
    par_ajuste, par_bandera, radio_ajuste, vdev_ajuste,
};

const PLAZO_US: u64 = 5_000_000;
/// El identificador PCI del QCA9377, que el firmware espera también fuera de PCIe.
const DISPOSITIVO_9377: u16 = 0x0042;
const PLAZO_ORDEN_US: u64 = 3_000_000;
/// Búferes para las tramas de gestión que van por WMI.
const GESTIONES: usize = 16;
const BUFFER_GESTION: usize = 2048;
const BUFFER_BALIZA: usize = 2048;
const MAX_VDEVS: usize = 4;
/// Memoria del equipo que se le puede prestar al firmware, como mucho.
const MAX_MEMORIA: usize = 16 << 20;

const CANALES_2G: [u8; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
const CANALES_5G: [u8; 25] = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136, 140, 144, 149, 153, 157, 161, 165];

struct Plantilla {
    cabeza: Vec<u8>,
    cola: Vec<u8>,
    periodo: u8,
    cuenta: u8,
}

#[derive(Default)]
struct Vdev {
    mac: Mac,
    canal: Canal,
    baliza: Option<Plantilla>,
    /// Bit de cada AID con tramas guardadas; el 0, las de grupo.
    tim: [u8; 32],
    ssid: Vec<u8>,
}

/// Lo que se espera mientras se atiende todo lo demás.
#[derive(Default)]
struct Esperado {
    control: Vec<Vec<u8>>,
    servicio: Option<Servicio>,
    listo: Option<(Mac, u32)>,
    vdev: Option<(u32, u32)>,
    htt: Option<(u8, u8)>,
}

/// Las ROM de los QCA9377 que se atienden por USB y SDIO.
const ROM_DE_MENSAJES: [u32; 2] = [0x0502_0000, 0x0502_0001];

/// El camino de datos: con anillos en la memoria del equipo (PCIe) o dentro de
/// los mensajes.
enum Camino {
    Anillo(Htt),
    Mensajes(Alta),
}

impl Camino {
    fn hay_lugar(&self) -> bool {
        match self {
            Camino::Anillo(h) => h.hay_lugar(),
            Camino::Mensajes(a) => a.hay_lugar(),
        }
    }

    fn soltar(&mut self, id: usize) {
        match self {
            Camino::Anillo(h) => h.soltar(id),
            Camino::Mensajes(a) => a.soltar(id),
        }
    }

    fn descartadas(&self) -> u64 {
        match self {
            Camino::Anillo(h) => h.descartadas,
            Camino::Mensajes(a) => a.descartadas,
        }
    }

    fn recibir(&mut self, m: &[u8], mhz: u16, tramas: &mut Vec<Trama>) -> AvisoHtt {
        match self {
            Camino::Anillo(h) => h.recibir(m, mhz, tramas),
            Camino::Mensajes(a) => a.recibir(m, mhz, tramas),
        }
    }
}

pub struct Ath10k {
    bus: Medio,
    /// Solo por PCIe: los buses de mensajes no leen la memoria del equipo.
    dma: Option<Dma>,
    hw: Hw,
    firmware: Firmware,
    identidad: (u16, u16, u16, u16),
    diario: Diario,
    imagen: Imagen,
    dialecto: Dialecto,
    htc: Htc,
    extremo_wmi: u8,
    extremo_htt: u8,
    htt: Option<Camino>,
    htt_mayor: u8,
    servicio: Servicio,
    mac: Mac,
    vdevs: [Vdev; MAX_VDEVS],
    region: Vec<CanalPermitido>,
    pais: [u8; 2],
    cola: Vec<Suceso>,
    esperado: Esperado,
    /// Memoria que el firmware usa mientras corre.
    prestada: Vec<Coherente>,
    codigo: Option<Coherente>,
    balizas: Option<Coherente>,
    gestiones: Option<Coherente>,
    gestion_marca: [Option<u32>; GESTIONES],
    lleno: bool,
    corriendo: bool,
    caidas: u32,
    cuentas: Contadores,
    /// Avisos repetidos de un bus que falla: se anota el primero.
    fallos_de_bus: u32,
}

fn dbm_de_snr(snr: u32) -> i8 {
    (-95 + snr.min(127) as i32).clamp(-128, 0) as i8
}

impl Ath10k {
    pub fn nuevo(bus: Medio, hw: Hw, imagen: Imagen, firmware: Firmware, identidad: (u16, u16, u16, u16), diario: Diario) -> Result<Ath10k, Fallo> {
        let dialecto = match imagen.wmi {
            WMI_TLV => Dialecto::Tlv,
            WMI_10_2_4 => Dialecto::DiezDos,
            WMI_10_4 => Dialecto::DiezCuatro,
            v => return Err(Fallo::no_soportado(&format!("la versión {} del WMI de «{}»", v, imagen.archivo))),
        };
        let dma = match &bus {
            Medio::Pci(pci) => Some(Dma::nuevo(&pci.aparato, 32)?),
            Medio::Mensajes(_) => None,
        };
        let mut a = Ath10k {
            bus,
            dma,
            hw,
            firmware,
            identidad,
            diario,
            imagen,
            dialecto,
            htc: Htc::nuevo(false),
            extremo_wmi: 0,
            extremo_htt: 0,
            htt: None,
            htt_mayor: 0,
            servicio: Servicio::default(),
            mac: [0; 6],
            vdevs: Default::default(),
            region: Vec::new(),
            pais: *b"00",
            cola: Vec::new(),
            esperado: Esperado::default(),
            prestada: Vec::new(),
            codigo: None,
            balizas: None,
            gestiones: None,
            gestion_marca: [None; GESTIONES],
            lleno: false,
            corriendo: false,
            caidas: 0,
            cuentas: Contadores::default(),
            fallos_de_bus: 0,
        };
        a.arrancar()?;
        Ok(a)
    }

    fn detener(&mut self) -> Result<(), Fallo> {
        self.corriendo = false;
        let r = self.bus.detener();
        // Con el chip reiniciado ya no escribe en nada de esto.
        self.htt = None;
        self.prestada.clear();
        self.codigo = None;
        self.gestion_marca = [None; GESTIONES];
        self.lleno = false;
        self.cola.clear();
        self.vdevs = Default::default();
        r
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        let r = self.arrancar_de_verdad();
        if let Err(f) = &r {
            self.diario.avisar(format!("no arrancó: {} ({})", f, self.bus.estado()));
            let _ = self.detener();
        }
        r
    }

    fn arrancar_de_verdad(&mut self) -> Result<(), Fallo> {
        let chip = fw::Chip {
            carga: self.hw.carga,
            pata_uart: self.hw.pata_uart,
            parametro_otp: self.hw.parametro_otp,
            largo_placa: self.hw.largo_placa,
            largo_placa_ext: self.hw.largo_placa_ext,
        };
        let arrancado = match &mut self.bus {
            Medio::Pci(pci) => {
                pci.reiniciar()?;
                pci.iniciar_motores()?;
                pci.configurar_objetivo(self.hw.bancos)?;
                pci.despertar_cpu();
                let info = bmi::info(pci)?;
                self.diario.anotar(format!("ROM versión {:#010x}, tipo {}", info.version, info.tipo));
                let placa = fw::Placa { bus: "pci", pci: self.identidad, chip: self.identidad.1 };
                fw::arrancar(pci, self.dma.as_ref(), &self.firmware, self.hw.carpeta, &self.imagen, &chip, &placa, HI, &mut self.diario)?
            }
            Medio::Mensajes(m) => {
                m.preparar()?;
                // Si no contesta, quedó con firmware: se reinicia y se repite.
                let info = match bmi::info(&mut **m) {
                    Ok(info) => info,
                    Err(_) => {
                        m.preparar()?;
                        bmi::info(&mut **m)?
                    }
                };
                self.diario.anotar(format!("ROM versión {:#010x}, tipo {}", info.version, info.tipo));
                if !ROM_DE_MENSAJES.contains(&info.version) {
                    return Err(Fallo::no_soportado(&format!("la ROM {:#010x} por {}", info.version, m.nombre())));
                }
                m.configurar().map_err(|e| e.en("al configurar el bus"))?;
                let bus = if m.nombre() == "USB" { "usb" } else { "sdio" };
                let placa = fw::Placa { bus, pci: self.identidad, chip: DISPOSITIVO_9377 };
                fw::arrancar(&mut **m, None, &self.firmware, self.hw.carpeta, &self.imagen, &chip, &placa, HI, &mut self.diario)?
            }
        };
        let Arrancado { intercambio, placa } = arrancado;
        self.codigo = intercambio;
        self.diario.anotar(format!("firmware {} ({}), placa {}", self.imagen.version, self.imagen.archivo, placa));
        self.htc = Htc::nuevo(false);
        self.esperado = Esperado::default();
        match &mut self.bus {
            Medio::Pci(pci) => {
                pci.arrancado();
                pci.alimentar();
                pci.habilitar_interrupciones();
            }
            Medio::Mensajes(m) => m.arrancado()?,
        }
        let listo = self.control("el «listo» del HTC")?;
        self.htc.leer_listo(&listo)?;
        if let Medio::Mensajes(m) = &mut self.bus {
            m.tras_listo()?;
        }
        let creditos = self.htc.listo.creditos;
        self.extremo_wmi = self.conectar(SERVICIO_WMI_CONTROL, creditos, false)?;
        self.extremo_htt = self.conectar(SERVICIO_HTT, 0, true)?;
        let m = self.htc.completar(true, 0)?;
        self.bus.enviar(Cola::Control, &[&m], 0)?;

        self.iniciar_wmi()?;
        self.iniciar_htt()?;
        self.corriendo = true;
        Ok(())
    }

    /// Si el firmware da por enviado lo escrito, el HTT también gasta créditos.
    fn htt_con_creditos(&self) -> bool {
        matches!(&self.bus, Medio::Mensajes(m) if m.confirma_al_escribir())
    }

    fn control(&mut self, que: &str) -> Result<Vec<u8>, Fallo> {
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            !self.esperado.control.is_empty()
        }) {
            return Err(Fallo::plazo(&format!("{} ({})", que, self.bus.estado())));
        }
        Ok(self.esperado.control.remove(0))
    }

    fn conectar(&mut self, servicio: u16, creditos: u16, sin_flujo: bool) -> Result<u8, Fallo> {
        let m = self.htc.pedir_servicio(servicio, creditos, sin_flujo)?;
        self.bus.enviar(Cola::Control, &[&m], 0)?;
        let r = self.control("la conexión de un servicio HTC")?;
        self.htc.leer_conectado(&r, servicio, creditos)
    }

    fn iniciar_wmi(&mut self) -> Result<(), Fallo> {
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            self.esperado.servicio.is_some()
        }) {
            return Err(Fallo::plazo("el aviso de servicio listo del WMI"));
        }
        let servicio = self.esperado.servicio.take().unwrap_or_default();
        let diez_cuatro = self.dialecto == Dialecto::DiezCuatro;
        // Por SDIO el firmware tiene menos memoria.
        let sdio = self.bus.nombre() == "SDIO";
        let recursos = Recursos {
            pares: match () {
                () if diez_cuatro => 48,
                () if sdio => 15,
                () => 33,
            },
            tids: match () {
                () if diez_cuatro => 0x60,
                () if sdio => 30,
                () => 0x42,
            },
            msdus: match () {
                () if diez_cuatro => 0x590,
                () if sdio => 0x400,
                () => 0x420,
            },
            saltos: 0x10,
            wds: 0x20,
            cadenas: (1 << self.hw.cadenas) - 1,
            reordena_todo: servicio.sabe(0x41),
        };
        let trozos = self.prestar(&servicio, &recursos)?;
        self.servicio = servicio;
        let o = self.dialecto.iniciar(&recursos, &trozos);
        self.esperado.listo = None;
        self.orden(o)?;
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            self.esperado.listo.is_some()
        }) {
            return Err(Fallo::plazo("que el firmware acepte la configuración (WMI listo)"));
        }
        let (mac, estado) = self.esperado.listo.take().unwrap_or_default();
        if estado != 0 {
            return Err(Fallo::protocolo(format!("el firmware rechazó la configuración (estado {:#x})", estado)));
        }
        self.mac = mac;
        Ok(())
    }

    /// La memoria que el firmware pide al equipo para sus tablas.
    fn prestar(&mut self, s: &Servicio, r: &Recursos) -> Result<Vec<(u32, u32, u32)>, Fallo> {
        let mut trozos = Vec::new();
        let mut total = 0usize;
        for &(peticion, unidad, que, unidades) in &s.memoria {
            let n = if que & 0x6 != 0 {
                r.pares + 1
            } else if que & 0x1 != 0 {
                MAX_VDEVS as u32 + 1
            } else {
                unidades
            };
            let largo = (n as usize).saturating_mul((unidad as usize).next_multiple_of(4));
            total = total.saturating_add(largo);
            if largo == 0 || total > MAX_MEMORIA {
                return Err(Fallo::protocolo(format!("el firmware pide {} unidades de {} bytes (petición {})", n, unidad, peticion)));
            }
            let Some(dma) = &self.dma else {
                return Err(Fallo::protocolo(format!("el firmware pide memoria del equipo por {}", self.bus.nombre())));
            };
            let memoria = dma.coherente(largo)?;
            memoria.poner_cero(0, largo);
            trozos.push((peticion, memoria.bus() as u32, largo as u32));
            self.prestada.push(memoria);
        }
        Ok(trozos)
    }

    fn iniciar_htt(&mut self) -> Result<(), Fallo> {
        let continuos = self.hw.familia == Familia::Ar99x0;
        let (camino, pedir) = match &self.dma {
            Some(dma) => {
                let htt = Htt::nuevo(dma, self.imagen.htt, continuos, continuos)?;
                let pedir = htt.pedir_version();
                (Camino::Anillo(htt), pedir)
            }
            None => (Camino::Mensajes(Alta::default()), Alta::pedir_version()),
        };
        self.htt = Some(camino);
        self.esperado.htt = None;
        self.mensaje_htt(&pedir)?;
        if !espera::hasta(PLAZO_US, || {
            self.bombear();
            self.esperado.htt.is_some()
        }) {
            return Err(Fallo::plazo("la versión del camino de datos (HTT)"));
        }
        let (mayor, menor) = self.esperado.htt.take().unwrap_or_default();
        self.diario.anotar(format!("HTT {}.{}", mayor, menor));
        if mayor != 2 && mayor != 3 {
            return Err(Fallo::no_soportado(&format!("el HTT {}.{} del firmware", mayor, menor)));
        }
        self.htt_mayor = mayor;
        let mensajes = match &mut self.htt {
            Some(Camino::Anillo(htt)) => {
                let mut v: Vec<Vec<u8>> = htt.banco().into_iter().collect();
                v.push(htt.configurar_anillo());
                v.push(htt.configurar_agregacion());
                v
            }
            Some(Camino::Mensajes(_)) => alloc::vec![Alta::configurar_anillo(), Alta::configurar_agregacion()],
            None => return Err(Fallo::protocolo("sin camino de datos")),
        };
        for m in mensajes {
            self.mensaje_htt(&m)?;
        }
        Ok(())
    }

    /// Un mensaje HTT de control (por donde van los datos).
    fn mensaje_htt(&mut self, m: &[u8]) -> Result<(), Fallo> {
        let paquete = if self.htt_con_creditos() {
            self.armar_con_creditos(self.extremo_htt, m, "créditos del camino de datos")?
        } else {
            self.htc.armar(self.extremo_htt, m, true)?
        };
        self.esperar_lugar(Cola::Htt, 1)?;
        self.bus.enviar(Cola::Htt, &[&paquete], u16::from(self.extremo_htt))
    }

    /// Arma un mensaje, atendiendo lo que llegue hasta que haya créditos.
    fn armar_con_creditos(&mut self, extremo: u8, m: &[u8], que: &str) -> Result<Vec<u8>, Fallo> {
        let mut paquete = None;
        let mut fallo = None;
        espera::hasta(PLAZO_ORDEN_US, || match self.htc.armar(extremo, m, false) {
            Ok(p) => {
                paquete = Some(p);
                true
            }
            Err(f) if f.causa == Causa::Lleno => {
                self.bombear();
                false
            }
            Err(f) => {
                fallo = Some(f);
                true
            }
        });
        if let Some(f) = fallo {
            return Err(f);
        }
        paquete.ok_or_else(|| Fallo::plazo(que))
    }

    fn esperar_lugar(&mut self, cola: Cola, n: usize) -> Result<(), Fallo> {
        if espera::hasta(PLAZO_ORDEN_US, || self.bus.lugar(cola) >= n) {
            Ok(())
        } else {
            Err(Fallo::plazo(&format!("lugar en la cola {:?} (el chip no consume lo enviado)", cola)))
        }
    }

    /// Manda una orden WMI, esperando créditos si no hay.
    fn orden(&mut self, o: Orden) -> Result<(), Fallo> {
        let mut m = Armado::default();
        m.u32(o.id).bytes(&o.datos);
        let paquete = self.armar_con_creditos(self.extremo_wmi, &m.0, &format!("créditos para la orden WMI {:#x}", o.id))?;
        self.esperar_lugar(Cola::Wmi, 1)?;
        self.bus.enviar(Cola::Wmi, &[&paquete], u16::from(self.extremo_wmi)).map_err(|e| e.en(&format!("orden WMI {:#x}", o.id)))
    }

    /// Recoge todo lo que haya llegado.
    fn bombear(&mut self) {
        let llegados = match self.bus.recibir() {
            Ok(v) => v,
            Err(f) => {
                if self.fallos_de_bus == 0 {
                    self.diario.avisar(format!("al recibir: {}", f));
                }
                self.fallos_de_bus = self.fallos_de_bus.saturating_add(1);
                return;
            }
        };
        for (directo, m) in llegados {
            if directo {
                // Solo HTT, con su cabecera HTC sin créditos.
                if let Some(d) = m.get(8..) {
                    self.de_htt(d);
                }
                continue;
            }
            let (extremo, datos) = match self.htc.recibir(&m) {
                Ok(Some(r)) => (r.extremo, r.datos),
                Ok(None) => continue,
                Err(f) => {
                    self.cuentas.rx_errores += 1;
                    self.diario.anotar(format!("{}", f));
                    continue;
                }
            };
            if extremo == 0 {
                self.esperado.control.push(datos.to_vec());
            } else if extremo == self.extremo_wmi {
                self.de_wmi(datos);
            } else if extremo == self.extremo_htt {
                self.de_htt(datos);
            }
        }
    }

    fn de_htt(&mut self, m: &[u8]) {
        let mhz = self.vdevs.iter().map(|v| v.canal.primario).find(|&m| m != 0).unwrap_or(0);
        let Some(htt) = &mut self.htt else { return };
        let mut tramas = Vec::new();
        let aviso = htt.recibir(m, mhz, &mut tramas);
        match aviso {
            AvisoHtt::Version { mayor, menor } => self.esperado.htt = Some((mayor, menor)),
            AvisoHtt::Creditos(n) => {
                let cuantos = u16::try_from(n.unsigned_abs()).unwrap_or(u16::MAX);
                if n < 0 {
                    self.htc.quitar(self.extremo_htt, cuantos);
                } else {
                    self.htc.devolver(self.extremo_htt, cuantos);
                }
            }
            AvisoHtt::Enviadas(v) => {
                // Una de gestión confirmada devuelve su crédito.
                if m.first() == Some(&0xe) && matches!(&self.bus, Medio::Mensajes(b) if b.confirma_al_escribir()) {
                    self.htc.devolver(self.extremo_htt, 1);
                }
                for (marca, acusada) in v {
                    self.cola.push(Suceso::Enviada { marca, acusada });
                }
                if self.lleno && self.htt.as_ref().is_some_and(Camino::hay_lugar) {
                    self.lleno = false;
                    self.cola.push(Suceso::HayLugar);
                }
            }
            AvisoHtt::Nada => {}
        }
        for t in tramas {
            self.cuentas.rx_tramas += 1;
            self.cuentas.rx_bytes += t.datos.len() as u64;
            self.cola.push(Suceso::Trama(t));
        }
    }

    fn de_wmi(&mut self, m: &[u8]) {
        if m.len() < 4 {
            return;
        }
        let id = o32(m, 0) & 0x00ff_ffff;
        let extendido = self.imagen.tiene(0);
        match self.dialecto.leer(id, &m[4..], extendido) {
            Aviso::ServicioListo(s) => self.esperado.servicio = Some(s),
            Aviso::Listo { mac, estado } => self.esperado.listo = Some((mac, estado)),
            Aviso::VdevArrancado { vdev, estado } => self.esperado.vdev = Some((vdev, estado)),
            Aviso::VdevParado { .. } => {}
            Aviso::Busqueda { tipo, motivo } => match tipo {
                // Terminada, fallida al empezar o descartada.
                0x2 => self.cola.push(Suceso::FinBusqueda { cancelada: motivo == 1 }),
                0x40 | 0x10 => self.cola.push(Suceso::FinBusqueda { cancelada: true }),
                _ => {}
            },
            Aviso::Canal { mhz, banderas, ruido, .. } => {
                if banderas & 1 != 0 {
                    let o = Ocupacion { mhz: mhz as u16, ruido: ruido.clamp(-128, 0) as i8, ..Ocupacion::default() };
                    self.cola.push(Suceso::Ocupacion(o));
                }
            }
            Aviso::Expulsada { mac } => self.cola.push(Suceso::Expulsada { mac }),
            Aviso::Gestion { canal, snr, estado, trama, .. } => self.gestion_recibida(canal, snr, estado, trama),
            Aviso::GestionEnviada { descriptor, estado } => {
                if let Some(marca) = self.gestion_marca.get_mut(descriptor as usize).and_then(Option::take)
                    && marca != 0
                {
                    self.cola.push(Suceso::Enviada { marca, acusada: estado == 0 });
                }
            }
            Aviso::Balizas { vdevs } => self.balizar(vdevs),
            Aviso::Otro(_) => {}
        }
    }

    fn gestion_recibida(&mut self, canal: u32, snr: u32, estado: u32, mut trama: Vec<u8>) {
        // CRC, descifrado o clave que falta.
        if estado & (0x1 | 0x8 | 0x20) != 0 || trama.len() < 24 {
            self.cuentas.rx_errores += 1;
            return;
        }
        let mut marcas = 0;
        if estado & 0x10 != 0 {
            marcas |= recibida::MICHAEL_MAL;
        }
        if trama[1] & 0x40 != 0 {
            marcas |= recibida::DESCIFRADA;
            // Acción, desautenticación y desasociación dirigidas conservan la
            // cabecera y el MIC; las demás llegan ya sin ellos.
            let subtipo = trama[0] >> 4;
            if trama[4] & 1 != 0 || !matches!(subtipo, 0xa | 0xc | 0xd) {
                marcas |= recibida::SIN_CABECERA | recibida::SIN_FINAL;
                trama[1] &= !0x40;
            }
        }
        let banda = if canal <= 14 { Banda::G2 } else { Banda::G5 };
        let mhz = u8::try_from(canal).ok().and_then(|n| mhz_de(banda, n)).unwrap_or(0);
        self.cuentas.rx_tramas += 1;
        self.cuentas.rx_bytes += trama.len() as u64;
        self.cola.push(Suceso::Trama(Trama { datos: trama, mhz, senal: dbm_de_snr(snr), ruido: -95, marcas, ..Trama::default() }));
    }

    /// El firmware 10.x pide la baliza de cada punto antes de cada intervalo.
    fn balizar(&mut self, mapa: u32) {
        for n in 0..MAX_VDEVS {
            if mapa & (1 << n) == 0 {
                continue;
            }
            let Some(v) = self.vdevs.get_mut(n) else { continue };
            let Some(p) = &mut v.baliza else { continue };
            let primero = v.tim[0] & 1 != 0;
            let tim = elemento_tim(&v.tim, p.cuenta, p.periodo);
            let dtim = p.cuenta == 0;
            p.cuenta = if p.cuenta == 0 { p.periodo.saturating_sub(1) } else { p.cuenta - 1 };
            let mut b = p.cabeza.clone();
            b.extend_from_slice(&tim);
            b.extend_from_slice(&p.cola);
            let Some(memoria) = &self.balizas else { continue };
            if b.len() > BUFFER_BALIZA || self.bus.lugar(Cola::Wmi) == 0 {
                continue;
            }
            memoria.copiar_a(n * BUFFER_BALIZA, &b);
            controlador::pci::dma::publicar();
            let bus = memoria.bus() as u32 + (n * BUFFER_BALIZA) as u32;
            let o = self.dialecto.enviar_baliza(n as u32, b.len() as u32, bus, 0x0080, dtim, dtim && primero);
            let mut m = Armado::default();
            m.u32(o.id).bytes(&o.datos);
            // Sin esperar créditos: la baliza siguiente la vuelve a pedir.
            if let Ok(paquete) = self.htc.armar(self.extremo_wmi, &m.0, false)
                && let Err(f) = self.bus.enviar(Cola::Wmi, &[&paquete], u16::from(self.extremo_wmi))
            {
                self.diario.anotar(format!("baliza: {}", f));
            }
        }
    }

    fn canal_fw(&self, c: &Canal) -> CanalFw {
        let dos = c.banda == Banda::G2;
        let permitido = self.region.iter().find(|p| p.mhz == c.primario);
        let modo = match (c.ancho, dos) {
            (Ancho::M20SinHt, true) => modo_fisico::G,
            (Ancho::M20SinHt, false) => modo_fisico::A,
            (Ancho::M20, true) => modo_fisico::HT20_2,
            (Ancho::M20, false) => modo_fisico::VHT20,
            (Ancho::M40, true) => modo_fisico::HT40_2,
            (Ancho::M40, false) => modo_fisico::VHT40,
            (Ancho::M80, _) => modo_fisico::VHT80,
            (Ancho::M80Mas80, _) => modo_fisico::VHT80_80,
            (Ancho::M160 | Ancho::M320, _) => modo_fisico::VHT160,
        };
        let mut banderas = canal_bandera::HT | canal_bandera::VHT;
        if c.ancho >= Ancho::M40 && c.secundario_arriba() {
            banderas |= canal_bandera::HT40_ARRIBA;
        }
        let limites = permitido.map_or(limite::SOLO_ESCUCHAR, |p| p.limites);
        if limites & limite::RADAR != 0 {
            banderas |= canal_bandera::RADAR | canal_bandera::PASIVO;
        }
        if limites & limite::SOLO_ESCUCHAR != 0 {
            banderas |= canal_bandera::PASIVO;
        } else {
            banderas |= canal_bandera::ADHOC;
        }
        let dbm = permitido.map_or(17, |p| p.potencia_max).clamp(0, 30) as u8;
        CanalFw {
            mhz: c.primario,
            centro: if c.centro == 0 { c.primario } else { c.centro },
            centro2: c.centro2,
            modo,
            banderas,
            potencia: dbm * 2,
        }
    }

    /// Le dice al firmware los canales y el dominio regulatorio.
    fn aplicar_region(&mut self) -> Result<(), Fallo> {
        let lista: Vec<CanalFw> = self
            .region
            .iter()
            .filter(|p| p.limites & limite::APAGADO == 0)
            .filter_map(|p| Canal::de_20(p.mhz))
            .map(|c| {
                let mut f = self.canal_fw(&c);
                f.modo = if c.banda == Banda::G2 { modo_fisico::G } else { modo_fisico::A };
                f
            })
            .collect();
        if lista.is_empty() {
            return Err(Fallo::nuevo(Causa::Argumento, "la región no deja ningún canal"));
        }
        let o = self.dialecto.canales(&lista);
        self.orden(o)?;
        // Límites de conformidad: FCC, MKK o ETSI según el país.
        let ctl = match &self.pais {
            b"US" | b"CA" => 0x10,
            b"JP" => 0x40,
            _ => 0x30,
        };
        let o = self.dialecto.region(self.servicio.regdomain, self.servicio.regdomain, self.servicio.regdomain, ctl, ctl);
        self.orden(o)
    }

    fn region_por_omision(&self) -> Vec<CanalPermitido> {
        let mut v = Vec::new();
        for n in CANALES_2G {
            let Some(mhz) = mhz_de(Banda::G2, n) else { continue };
            let limites = if n > 11 { limite::SOLO_ESCUCHAR } else { 0 };
            v.push(CanalPermitido { mhz, potencia_max: 20, limites });
        }
        for n in CANALES_5G {
            let Some(mhz) = mhz_de(Banda::G5, n) else { continue };
            // Sin país, en 5 GHz solo se escucha.
            let radar = if (52..=144).contains(&n) { limite::RADAR } else { 0 };
            v.push(CanalPermitido { mhz, potencia_max: 20, limites: limite::SOLO_ESCUCHAR | radar });
        }
        v
    }

    fn capacidades_de_banda(&self, banda: Banda) -> CapacidadesBanda {
        let s = &self.servicio;
        let flujos = usize::from(self.hw.flujos);
        let max = (s.potencia_max.min(30)) as i8;
        let numeros: &[u8] = if banda == Banda::G2 { &CANALES_2G } else { &CANALES_5G };
        let canales = numeros
            .iter()
            .filter_map(|&n| mhz_de(banda, n))
            .map(|mhz| CanalChip { mhz, potencia_max: max, limites: 0 })
            .collect();
        let ht = (s.ht & 0x1 != 0).then(|| {
            let mut e = [0u8; 26];
            // 20/40 MHz, DSSS en 40 y sin ahorro de antenas.
            let mut cap: u16 = 0x0002 | 0x1000 | 0x000c;
            if s.ht & 0x2 != 0 {
                cap |= 0x0020;
            }
            if s.ht & 0x800 != 0 {
                cap |= 0x0040;
            }
            if s.ht & 0x8 != 0 && self.hw.cadenas > 1 {
                cap |= 0x0080;
            }
            cap |= ((((s.ht & 0x30) >> 4) << 8) & 0x0300) as u16;
            if s.ht & 0x40 != 0 || s.ht & 0x3000 == 0x3000 {
                cap |= 0x0001;
            }
            if s.ht & 0x80 != 0 {
                cap |= 0x8000;
            }
            if s.vht & 0x3 != 0 {
                cap |= 0x0800;
            }
            e[..2].copy_from_slice(&cap.to_le_bytes());
            // A-MPDU de 64 KiB y 8 µs entre subtramas.
            e[2] = 3 | 6 << 2;
            for m in e[3..3 + flujos.min(4)].iter_mut() {
                *m = 0xff;
            }
            e[15] = 0x01;
            e
        });
        let vht = (banda == Banda::G5 && s.vht != 0).then(|| {
            let mut e = [0u8; 12];
            // Sin conformado de haz: no se configura.
            let cap = s.vht & !(1 << 11 | 1 << 12 | 1 << 19 | 1 << 20);
            e[..4].copy_from_slice(&cap.to_le_bytes());
            let mut mapa = 0u16;
            for i in 0..8 {
                mapa |= if i < flujos { 2 } else { 3 } << (2 * i);
            }
            e[4..6].copy_from_slice(&mapa.to_le_bytes());
            e[8..10].copy_from_slice(&mapa.to_le_bytes());
            e
        });
        CapacidadesBanda { banda, canales, tasas: if banda == Banda::G2 { 0x0fff } else { 0x0ff0 }, ht, vht, ..CapacidadesBanda::default() }
    }

    /// Arranca de nuevo un firmware caído, dejando dicho por qué cayó.
    fn recuperar(&mut self, motivo: String) {
        self.caidas += 1;
        self.diario.avisar(format!("{}; se vuelve a arrancar (caída {})", motivo, self.caidas));
        self.volcar();
        let region = core::mem::take(&mut self.region);
        let _ = self.detener();
        if self.caidas > 3 {
            self.diario.avisar("demasiadas caídas: la radio queda apagada");
            return;
        }
        match self.arrancar() {
            Ok(()) => {
                self.region = region;
                if let Err(f) = self.aplicar_region() {
                    self.diario.avisar(format!("tras la caída, la región: {}", f));
                }
                self.cola.push(Suceso::Caido { motivo });
            }
            Err(f) => self.diario.avisar(format!("no volvió a arrancar: {}", f)),
        }
    }

    /// Los registros que el firmware deja al caer.
    fn volcar(&mut self) {
        // hi_failure_state apunta a 60 palabras con el estado de la CPU.
        let Ok(estado) = self.bus.leer_diag(HI + 0x28) else {
            self.diario.avisar("no se pudo leer el estado de la caída");
            return;
        };
        let mut datos = [0u8; 240];
        if self.bus.leer_diag_en(estado, &mut datos).is_err() {
            self.diario.avisar(format!("no se pudo leer el volcado en {:#010x}", estado));
            return;
        }
        for (i, f) in datos.chunks_exact(16).enumerate() {
            self.diario.avisar(format!(
                "volcado [{:02}]: {:08x} {:08x} {:08x} {:08x}",
                i * 4,
                o32(f, 0),
                o32(f, 4),
                o32(f, 8),
                o32(f, 12)
            ));
        }
    }

    fn enviar_datos_htt(&mut self, vdev: u8, trama: &[u8], tid: u8, tipo: u8, cifrar: bool, marca: u32) -> Result<(), ErrorTx> {
        if !self.corriendo {
            return Err(ErrorTx::Suspendido);
        }
        let con_creditos = self.htt_con_creditos();
        let al_escribir = con_creditos;
        let lugar = self.bus.lugar(Cola::Htt);
        match &mut self.htt {
            None => return Err(ErrorTx::Suspendido),
            Some(Camino::Anillo(htt)) => {
                if lugar < 2 || !htt.hay_lugar() {
                    self.lleno = true;
                    return Err(ErrorTx::ColaLlena);
                }
                let Some((id, cabecera, adelanto)) = htt.enviar(self.extremo_htt, trama, vdev, tid, tipo, cifrar, marca) else {
                    return Err(ErrorTx::Medida);
                };
                if self.bus.enviar(Cola::Htt, &[&cabecera, adelanto], 0).is_err() {
                    htt.soltar(id);
                    return Err(ErrorTx::Ausente);
                }
            }
            Some(Camino::Mensajes(alta)) => {
                if lugar == 0 || !alta.hay_lugar() {
                    self.lleno = true;
                    return Err(ErrorTx::ColaLlena);
                }
                let Some((id, m)) = alta.enviar(trama, vdev, tid, tipo, cifrar, marca, al_escribir) else {
                    return Err(ErrorTx::Medida);
                };
                let paquete = match self.htc.armar(self.extremo_htt, &m, !con_creditos) {
                    Ok(p) => p,
                    Err(f) => {
                        if let Some(id) = id {
                            alta.soltar(id);
                        }
                        if f.causa == Causa::Lleno {
                            self.lleno = true;
                            return Err(ErrorTx::ColaLlena);
                        }
                        return Err(ErrorTx::Medida);
                    }
                };
                if self.bus.enviar(Cola::Htt, &[&paquete], 0).is_err() {
                    if let Some(id) = id {
                        alta.soltar(id);
                    }
                    return Err(ErrorTx::Ausente);
                }
                // Sin confirmación aparte: enviada al escribirla.
                if id.is_none() && marca != 0 {
                    self.cola.push(Suceso::Enviada { marca, acusada: true });
                }
            }
        }
        self.cuentas.tx_tramas += 1;
        self.cuentas.tx_bytes += trama.len() as u64;
        Ok(())
    }
}

/// El elemento TIM de una baliza.
fn elemento_tim(bits: &[u8; 32], cuenta: u8, periodo: u8) -> Vec<u8> {
    let grupo = cuenta == 0 && bits[0] & 1 != 0;
    let octetos = bits.iter().enumerate().map(|(i, &b)| (i, if i == 0 { b & !1 } else { b })).filter(|&(_, b)| b != 0);
    let primero = octetos.clone().next().map_or(0, |(i, _)| i) & !1;
    let ultimo = octetos.last().map_or(primero, |(i, _)| i);
    let mut e = alloc::vec![5, (ultimo - primero + 4) as u8, cuenta, periodo, primero as u8 | u8::from(grupo)];
    for i in primero..=ultimo {
        let b = bits.get(i).copied().unwrap_or(0);
        e.push(if i == 0 { b & !1 } else { b });
    }
    e
}

impl Radio for Ath10k {
    fn describir(&self) -> String {
        format!(
            "{} por {}, firmware {} (WMI {}, HTT {}), {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.hw.nombre,
            self.bus.nombre(),
            self.imagen.version,
            self.imagen.wmi,
            self.imagen.htt,
            self.mac[0],
            self.mac[1],
            self.mac[2],
            self.mac[3],
            self.mac[4],
            self.mac[5]
        )
    }

    fn chip(&self) -> String {
        String::from(self.hw.nombre)
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.bus.ausente()
    }

    fn mac(&self) -> Mac {
        self.mac
    }

    fn capacidades(&self) -> Capacidades {
        let todos = [Cifrado::Wep40, Cifrado::Wep104, Cifrado::Tkip, Cifrado::Ccmp128, Cifrado::Ccmp256, Cifrado::Gcmp128, Cifrado::Gcmp256];
        // Los 802.11ac de primera tanda solo hacen CCMP de 128 bits.
        let cuantos = if self.hw.cifrados >= 11 { todos.len() } else { 4 };
        let cadenas = (1u8 << self.hw.cadenas) - 1;
        // Por USB y SDIO las repetidas las mira la pila y no hay monitor.
        let de_mensajes = matches!(self.bus, Medio::Mensajes(_));
        let sin = |v: u64, bit: u64| if de_mensajes { v & !bit } else { v };
        Capacidades {
            reparto: Reparto::Equipo,
            descarga: sin(
                descarga::BUSQUEDA
                    | descarga::TASA
                    | descarga::NUMERA
                    | descarga::REORDENA
                    | descarga::NEGOCIA_BA
                    | descarga::AHORRO
                    | descarga::REPETIDAS
                    | descarga::DUPLICADAS,
                descarga::REPETIDAS,
            ),
            sabe: sin(
                sabe::PUNTO_ACCESO | sabe::MONITOR | sabe::GESTION_PROTEGIDA | sabe::UAPSD | sabe::OCUPACION | sabe::AMSDU_EN_AMPDU | sabe::OWE,
                sabe::MONITOR,
            ),
            bandas: alloc::vec![self.capacidades_de_banda(Banda::G2), self.capacidades_de_banda(Banda::G5)],
            cifrados: todos[..cuantos].to_vec(),
            combinaciones: alloc::vec![Combinacion { estaciones: 1, puntos: 2, total: 3, canales: 1 }],
            antenas_tx: cadenas,
            antenas_rx: cadenas,
            nombres_por_busqueda: 16,
            extra_busqueda: 512,
            ventana_rx: 64,
            ventana_tx: 64,
            mtu_maximo: 1500,
            max_estaciones: 24,
            enlaces: 1,
            ..Capacidades::default()
        }
    }

    fn contadores(&self) -> Contadores {
        let mut c = self.cuentas.clone();
        c.rx_perdidas = self.htt.as_ref().map_or(0, Camino::descartadas);
        c.otros = alloc::vec![(String::from("caídas del firmware"), u64::from(self.caidas))];
        c
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if !self.corriendo {
            self.caidas = 0;
            self.arrancar()?;
        }
        if self.region.is_empty() {
            self.region = self.region_por_omision();
        }
        self.aplicar_region()
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        self.detener()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete, a: &mut Vec<Suceso>) {
        if self.corriendo && !self.bus.ausente() {
            if let Medio::Pci(pci) = &mut self.bus {
                let errores = pci.atender_interrupcion();
                if errores != 0 {
                    self.diario.anotar(format!("error en los motores de copia: {:#x}", errores));
                }
            }
            self.bombear();
            let confirmada = match &mut self.bus {
                Medio::Pci(pci) => pci.confirmar(),
                Medio::Mensajes(m) => m.confirmar_interrupcion(),
            };
            if let Err(f) = confirmada {
                self.diario.avisar(format!("interrupción: {}", f));
            }
            if self.bus.caido() {
                self.recuperar(String::from("el firmware se cayó"));
            }
        }
        a.append(&mut self.cola);
    }

    fn revisar(&mut self, a: &mut Vec<Suceso>) {
        if self.corriendo && !self.bus.ausente() {
            self.bombear();
            if self.bus.caido() {
                self.recuperar(String::from("el firmware se cayó"));
            }
        }
        if self.lleno && self.htt.as_ref().is_some_and(Camino::hay_lugar) && self.bus.lugar(Cola::Htt) >= 2 {
            self.lleno = false;
            self.cola.push(Suceso::HayLugar);
        }
        a.append(&mut self.cola);
    }

    fn region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.pais = region.pais;
        self.region = region.canales.clone();
        self.aplicar_region()
    }

    fn crear_vdev(&mut self, vdev: u8, modo: Modo, mac: Mac) -> Result<(), Fallo> {
        let tipo = match modo {
            Modo::Estacion => TIPO_ESTACION,
            Modo::PuntoAcceso => TIPO_AP,
            Modo::Monitor => TIPO_MONITOR,
        };
        let o = self.dialecto.vdev_crear(u32::from(vdev), tipo, mac);
        self.orden(o)?;
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            *v = Vdev { mac, ..Vdev::default() };
        }
        // El par propio del punto de acceso, para sus tramas de grupo.
        if modo == Modo::PuntoAcceso {
            self.crear_par(vdev, mac)?;
        }
        Ok(())
    }

    fn borrar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        let Some(v) = self.vdevs.get(usize::from(vdev)) else { return Ok(()) };
        let mac = v.mac;
        if v.baliza.is_some() {
            self.borrar_par(vdev, mac)?;
        }
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            *v = Vdev::default();
        }
        let o = self.dialecto.vdev_borrar(u32::from(vdev));
        self.orden(o)
    }

    fn arrancar_vdev(&mut self, vdev: u8, canal: &Canal, reinicio: bool, enlace: &Enlace) -> Result<(), Fallo> {
        let f = self.canal_fw(canal);
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.canal = *canal;
            v.ssid = enlace.ssid.clone();
        }
        let o = self.dialecto.vdev_arrancar(
            u32::from(vdev),
            &f,
            reinicio,
            u32::from(enlace.intervalo.max(1)),
            u32::from(enlace.dtim.max(1)),
            &enlace.ssid,
            enlace.ssid_oculto,
            false,
        );
        self.esperado.vdev = None;
        self.orden(o)?;
        if !espera::hasta(PLAZO_ORDEN_US, || {
            self.bombear();
            self.esperado.vdev.is_some_and(|r| r.0 == u32::from(vdev))
        }) {
            return Err(Fallo::plazo(&format!("el arranque del vdev {} en {}", vdev, canal.texto())));
        }
        match self.esperado.vdev.take() {
            Some((_, 0)) | None => Ok(()),
            Some((_, e)) => Err(Fallo::protocolo(format!("el firmware no arrancó el vdev {} en {} (estado {})", vdev, canal.texto(), e))),
        }
    }

    fn parar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        if let Some(v) = self.vdevs.get_mut(usize::from(vdev)) {
            v.canal = Canal::default();
        }
        let o = self.dialecto.vdev_parar(u32::from(vdev));
        self.orden(o)
    }

    fn subir_vdev(&mut self, vdev: u8, aid: u16, bssid: Mac) -> Result<(), Fallo> {
        let o = self.dialecto.vdev_subir(u32::from(vdev), u32::from(aid), bssid);
        self.orden(o)
    }

    fn bajar_vdev(&mut self, vdev: u8) -> Result<(), Fallo> {
        let o = self.dialecto.vdev_bajar(u32::from(vdev));
        self.orden(o)
    }

    fn edca(&mut self, vdev: u8, edca: &[Edca; 4]) -> Result<(), Fallo> {
        // La familia los ordena BK, BE, VI, VO; el firmware, BE, BK, VI, VO.
        let p = |e: &Edca| (u32::from(e.cw_min), u32::from(e.cw_max), u32::from(e.aifsn), u32::from(e.txop), u32::from(e.admision));
        let o = self.dialecto.edca(u32::from(vdev), &[p(&edca[1]), p(&edca[0]), p(&edca[2]), p(&edca[3])]);
        self.orden(o)
    }

    fn ajustar_enlace(&mut self, vdev: u8, enlace: &Enlace) -> Result<(), Fallo> {
        let v = u32::from(vdev);
        let ajustes = [
            (vdev_ajuste::RANURA, if enlace.ranura_corta { 2 } else { 1 }),
            (vdev_ajuste::PREAMBULO, if enlace.preambulo_corto { 2 } else { 1 }),
            (vdev_ajuste::INTERVALO_BALIZA, u32::from(enlace.intervalo.max(1))),
            (vdev_ajuste::DTIM, u32::from(enlace.dtim.max(1))),
        ];
        for (que, valor) in ajustes {
            let o = self.dialecto.vdev_ajuste(v, que, valor);
            self.orden(o)?;
        }
        Ok(())
    }

    fn crear_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        let o = self.dialecto.par_crear(u32::from(vdev), mac);
        self.orden(o)
    }

    fn borrar_par(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        let o = self.dialecto.par_borrar(u32::from(vdev), mac);
        self.orden(o)
    }

    fn asociar_par(&mut self, a: &Asociacion<'_>) -> Result<(), Fallo> {
        let e = a.estacion;
        let Some(enlace) = e.enlaces.first() else {
            return Err(Fallo::nuevo(Causa::Argumento, "la estación no trae lo que sabe hacer"));
        };
        let dos = a.canal.banda == Banda::G2;
        let tlv = self.dialecto == Dialecto::Tlv;
        let mut p = Asociado {
            vdev: u32::from(a.vdev),
            mac: a.mac,
            aid: u32::from(a.aid),
            escucha: u32::from(a.intervalo_escucha.max(1)),
            flujos: 1,
            banderas: par_bandera::AUTORIZADO,
            ..Asociado::default()
        };
        if !a.autorizada {
            // Hasta que termine el saludo de claves.
            p.banderas = par_bandera::FALTA_4_VIAS;
        }
        if e.wmm {
            p.banderas |= par_bandera::QOS;
            if a.modo == Modo::PuntoAcceso && e.uapsd != 0 {
                p.banderas |= par_bandera::APSD;
                p.tasas_capacidad |= 0x400;
            }
        }
        if e.gestion_protegida {
            p.banderas |= if tlv { par_bandera::PMF_TLV } else { par_bandera::PMF };
        }
        for (i, &t) in controlador::familias::wifi::TASAS_LEGADAS.iter().enumerate() {
            if enlace.tasas & (1 << i) != 0 {
                let cck = if i < 4 { 0x80 } else { 0 };
                p.legadas.push((t / 5) as u8 | cck);
            }
        }
        let ancho = enlace.ancho.min(a.canal.ancho);
        let mut modo = match (dos, enlace.tasas & 0x0ff0 != 0) {
            (true, false) => modo_fisico::B,
            (true, true) => modo_fisico::G,
            (false, _) => modo_fisico::A,
        };
        if let Some(ht) = enlace.ht {
            let cap = o16(&ht, 0);
            p.banderas |= par_bandera::HT;
            p.ht = u32::from(cap);
            p.max_mpdu = (1u32 << (13 + (ht[2] & 3))) - 1;
            p.densidad = [0u32, 1, 1, 1, 2, 4, 8, 16][usize::from((ht[2] >> 2) & 7)];
            p.tasas_capacidad |= 0x8;
            if cap & 0x0001 != 0 {
                p.banderas |= par_bandera::LDPC;
            }
            if ancho >= Ancho::M40 {
                p.banderas |= par_bandera::ANCHO_40;
                p.tasas_capacidad |= 0x2;
            }
            if cap & 0x0060 != 0 {
                p.tasas_capacidad |= 0x4;
            }
            if cap & 0x0080 != 0 {
                p.tasas_capacidad |= 0x20;
                p.banderas |= par_bandera::STBC;
            }
            if cap & 0x0300 != 0 {
                p.tasas_capacidad |= u32::from((cap & 0x0300) >> 8) << 6;
                p.banderas |= par_bandera::STBC;
            }
            for i in 0..32u8 {
                if ht.get(3 + usize::from(i / 8)).is_some_and(|b| b & (1 << (i % 8)) != 0) {
                    p.mcs.push(i);
                }
            }
            let flujos = p.mcs.last().map_or(1, |m| u32::from(m / 8) + 1);
            if flujos >= 3 {
                p.tasas_capacidad |= 0x200;
            } else if flujos == 2 {
                p.tasas_capacidad |= 0x1;
            }
            p.flujos = flujos.min(u32::from(enlace.flujos.max(1))).min(u32::from(self.hw.flujos));
            modo = match (dos, ancho >= Ancho::M40) {
                (true, false) => modo_fisico::HT20_2,
                (true, true) => modo_fisico::HT40_2,
                (false, false) => modo_fisico::HT20_5,
                (false, true) => modo_fisico::HT40_5,
            };
        }
        if let Some(vht) = enlace.vht {
            let cap = o32(&vht, 0);
            p.banderas |= par_bandera::VHT;
            if dos && !tlv {
                p.banderas |= par_bandera::VHT_2G;
            }
            p.vht = cap;
            p.max_mpdu = p.max_mpdu.max((1u32 << (13 + ((cap >> 23) & 7))) - 1);
            if ancho == Ancho::M80 {
                p.banderas |= par_bandera::ANCHO_80;
            }
            if ancho >= Ancho::M80Mas80 {
                p.banderas |= par_bandera::ANCHO_160;
            }
            p.vht_rx_mapa = u32::from(o16(&vht, 4));
            p.vht_rx_max = u32::from(o16(&vht, 6));
            p.vht_tx_mapa = u32::from(o16(&vht, 8));
            p.vht_tx_max = u32::from(o16(&vht, 10));
            let mut flujos = 0;
            for i in 0..8 {
                if (p.vht_rx_mapa >> (2 * i)) & 3 != 3 {
                    flujos = i + 1;
                }
            }
            p.flujos = flujos.min(u32::from(enlace.flujos.max(1))).min(u32::from(self.hw.flujos)).max(1);
            modo = match (dos, ancho) {
                (true, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::VHT20_2,
                (true, _) => modo_fisico::VHT40_2,
                (false, Ancho::M20 | Ancho::M20SinHt) => modo_fisico::VHT20,
                (false, Ancho::M40) => modo_fisico::VHT40,
                (false, Ancho::M80) => modo_fisico::VHT80,
                (false, Ancho::M80Mas80) => modo_fisico::VHT80_80,
                (false, _) => modo_fisico::VHT160,
            };
        }
        p.modo = modo;
        let o = self.dialecto.par_asociar(&p);
        self.orden(o)
    }

    fn autorizar_par(&mut self, vdev: u8, mac: Mac, si: bool) -> Result<(), Fallo> {
        let o = self.dialecto.par_ajuste(u32::from(vdev), mac, par_ajuste::AUTORIZADO, u32::from(si));
        self.orden(o)
    }

    fn instalar_clave(&mut self, k: &Instalacion<'_>) -> Result<(), Fallo> {
        let gcm = if self.dialecto == Dialecto::Tlv { 9 } else { 8 };
        let cifrado = match k.cifrado {
            _ if k.clave.is_empty() => 0,
            Cifrado::Wep40 | Cifrado::Wep104 => 1,
            Cifrado::Tkip => 2,
            Cifrado::Ccmp128 | Cifrado::Ccmp256 => 4,
            Cifrado::Gcmp128 | Cifrado::Gcmp256 => gcm,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        let mut banderas = u32::from(k.de_grupo);
        if k.de_grupo && k.para_enviar && matches!(k.cifrado, Cifrado::Wep40 | Cifrado::Wep104) {
            banderas |= 2;
        }
        let mic = if k.cifrado == Cifrado::Tkip && !k.clave.is_empty() { 8 } else { 0 };
        let o = self.dialecto.clave(u32::from(k.vdev), k.par, u32::from(k.indice), banderas, cifrado, k.clave, mic, k.rsc);
        self.orden(o)
    }

    fn vaciar(&mut self, vdev: u8, mac: Mac) -> Result<(), Fallo> {
        let o = self.dialecto.par_vaciar(u32::from(vdev), mac, u32::MAX);
        self.orden(o)
    }

    fn buscar(&mut self, vdev: u8, que: &Buscar) -> Result<(), Fallo> {
        let canales: Vec<u16> = que.canales.iter().map(|c| c.0).collect();
        // Sin sondas si el servicio pide todos los canales a la escucha.
        let pasivos = que.canales.iter().all(|c| !c.1);
        let nombres = if pasivos { Vec::new() } else { que.nombres.clone() };
        let extra = que.extra.concat();
        let o = self.dialecto.buscar(&Busqueda {
            vdev: u32::from(vdev),
            canales: &canales,
            nombres: &nombres,
            bssid: que.bssid,
            mac: que.mac,
            extra: &extra,
            activa_ms: u32::from(if que.activa_ms == 0 { 50 } else { que.activa_ms }),
            pasiva_ms: u32::from(if que.pasiva_ms == 0 { 150 } else { que.pasiva_ms }),
        });
        self.orden(o)
    }

    fn cancelar_busqueda(&mut self, _vdev: u8) -> Result<(), Fallo> {
        let o = self.dialecto.parar_busqueda();
        self.orden(o)
    }

    fn ahorro(&mut self, vdev: u8, como: &Ahorro) -> Result<(), Fallo> {
        let v = u32::from(vdev);
        if como.activo {
            // Despertar en cada DTIM (o cada tantos) y dormir tras el rato pedido.
            let ajustes = [
                (0, u32::from(como.dormir_dtims > 1)),
                (1, 1),
                (3, u32::from(como.espera_ms.max(1))),
                (4, u32::from(como.uapsd != 0)),
            ];
            for (que, valor) in ajustes {
                let o = self.dialecto.ahorro_ajuste(v, que, valor);
                self.orden(o)?;
            }
        }
        let o = self.dialecto.ahorro_modo(v, como.activo);
        self.orden(o)
    }

    fn potencia(&mut self, _vdev: u8, dbm: i8) -> Result<(), Fallo> {
        let medios = u32::from(dbm.clamp(0, 30) as u8) * 2;
        for que in [radio_ajuste::POTENCIA_2G, radio_ajuste::POTENCIA_5G] {
            let o = self.dialecto.ajuste_radio(que, medios);
            self.orden(o)?;
        }
        Ok(())
    }

    fn antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        let todas = (1u8 << self.hw.cadenas) - 1;
        if tx & todas == 0 || rx & todas == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "hace falta al menos una antena para enviar y otra para recibir"));
        }
        for (que, v) in [(radio_ajuste::CADENAS_TX, tx & todas), (radio_ajuste::CADENAS_RX, rx & todas)] {
            let o = self.dialecto.ajuste_radio(que, u32::from(v));
            self.orden(o)?;
        }
        Ok(())
    }

    fn baliza(&mut self, vdev: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        let n = usize::from(vdev);
        let Some(b) = baliza else {
            if let Some(v) = self.vdevs.get_mut(n) {
                v.baliza = None;
            }
            return Ok(());
        };
        if b.cabeza.len() + b.cola.len() + 40 > BUFFER_BALIZA {
            return Err(Fallo::nuevo(Causa::Argumento, "la baliza no cabe"));
        }
        if self.dialecto == Dialecto::Tlv {
            let mut trama = b.cabeza.clone();
            trama.extend_from_slice(&elemento_tim(&[0; 32], 0, b.dtim.max(1)));
            trama.extend_from_slice(&b.cola);
            let o = self.dialecto.plantilla_baliza(u32::from(vdev), b.cabeza.len() as u32, &trama);
            self.orden(o)?;
        } else if self.balizas.is_none() {
            let Some(dma) = &self.dma else { return Err(Fallo::no_soportado("balizas sin plantilla por este bus")) };
            self.balizas = Some(dma.coherente(MAX_VDEVS * BUFFER_BALIZA)?);
        }
        if let Some(v) = self.vdevs.get_mut(n) {
            v.baliza = Some(Plantilla { cabeza: b.cabeza.clone(), cola: b.cola.clone(), periodo: b.dtim.max(1), cuenta: 0 });
        }
        Ok(())
    }

    fn tim(&mut self, vdev: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        let Some(v) = self.vdevs.get_mut(usize::from(vdev)) else { return Ok(()) };
        let aid = usize::from(aid);
        let Some(b) = v.tim.get_mut(aid / 8) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el AID no cabe en el TIM"));
        };
        if hay {
            *b |= 1 << (aid % 8);
        } else {
            *b &= !(1 << (aid % 8));
        }
        Ok(())
    }

    fn enviar_gestion(&mut self, vdev: u8, mhz: u16, trama: &[u8], marca: u32) -> Result<(), ErrorTx> {
        if !self.corriendo {
            return Err(ErrorTx::Suspendido);
        }
        let cifrar = trama.get(1).is_some_and(|f| f & 0x40 != 0);
        // Por WMI si el firmware lo ofrece; si no, por el camino de datos.
        if self.dialecto == Dialecto::Tlv && self.servicio.sabe(0x4c) && self.dma.is_some() {
            if trama.len() > BUFFER_GESTION {
                return Err(ErrorTx::Medida);
            }
            let Some(i) = self.gestion_marca.iter().position(Option::is_none) else {
                self.lleno = true;
                return Err(ErrorTx::ColaLlena);
            };
            if self.gestiones.is_none() {
                let Some(dma) = &self.dma else { return Err(ErrorTx::NoSoportado) };
                self.gestiones = Some(dma.coherente(GESTIONES * BUFFER_GESTION).map_err(|_| ErrorTx::ColaLlena)?);
            }
            let Some(memoria) = &self.gestiones else { return Err(ErrorTx::ColaLlena) };
            memoria.copiar_a(i * BUFFER_GESTION, trama);
            controlador::pci::dma::publicar();
            let bus = memoria.bus() + (i * BUFFER_GESTION) as u64;
            let o = self.dialecto.gestion(u32::from(vdev), i as u32, u32::from(mhz), bus, trama);
            self.gestion_marca[i] = Some(marca);
            if let Err(f) = self.orden(o) {
                self.gestion_marca[i] = None;
                self.diario.anotar(format!("trama de gestión: {}", f));
                return Err(ErrorTx::Ausente);
            }
            self.cuentas.tx_tramas += 1;
            return Ok(());
        }
        if self.htt_mayor >= 3 {
            return self.enviar_datos_htt(vdev, trama, 17, TRAMA_GESTION, cifrar, marca);
        }
        // El envío aparte del HTT 2 lee la trama de la memoria del equipo.
        let lugar = self.bus.lugar(Cola::Htt);
        let htt = match &mut self.htt {
            Some(Camino::Anillo(htt)) => htt,
            Some(Camino::Mensajes(_)) => return Err(ErrorTx::NoSoportado),
            None => return Err(ErrorTx::Suspendido),
        };
        if lugar == 0 {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        }
        let Some((id, m)) = htt.enviar_gestion(trama, vdev, marca) else {
            self.lleno = true;
            return Err(ErrorTx::ColaLlena);
        };
        if let Err(f) = self.mensaje_htt(&m) {
            if let Some(htt) = &mut self.htt {
                htt.soltar(id);
            }
            self.diario.anotar(format!("trama de gestión: {}", f));
            return Err(ErrorTx::Ausente);
        }
        self.cuentas.tx_tramas += 1;
        Ok(())
    }

    fn enviar_datos(&mut self, vdev: u8, trama: &[u8], tid: u8, cifrar: bool, _de_grupo: bool, marca: u32) -> Result<(), ErrorTx> {
        self.enviar_datos_htt(vdev, trama, tid, TRAMA_NATIVA, cifrar, marca)
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if self.corriendo {
            let o = self.dialecto.suspender();
            if let Err(f) = self.orden(o) {
                notas.push(format!("el firmware no aceptó suspenderse: {}", f));
            }
        }
        if let Err(f) = self.detener() {
            notas.push(format!("al detener el chip: {}", f));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El firmware se perdió con la suspensión: se toma el aparato de nuevo.
        Err(Fallo::nuevo(Causa::Suspendido, "ath10k arranca su firmware de nuevo"))
    }
}
