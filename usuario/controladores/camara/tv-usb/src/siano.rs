//! Receptores SMS1xxx de Siano (DVB-T e ISDB-T). Llevan su propio procesador:
//! se le carga el firmware del modo que se quiera y se le habla por mensajes,
//! y el transporte llega también en mensajes por el mismo punto de entrada.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::usb::{AparatoUsb, TipoPunto};
use controlador::familias::camara::{EstadoSenal, InfoFrontal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::comun::argumento;
use crate::tele::{Forma, Puente, Toma};

// Los mensajes.
const SINTONIA_DVBT: u16 = 561;
const SINTONIA_DVBT_OK: u16 = 562;
const INICIAR: u16 = 578;
const INICIAR_OK: u16 = 579;
const AGREGAR_PID: u16 = 601;
const QUITAR_PID: u16 = 603;
const ESTADISTICAS: u16 = 615;
const ESTADISTICAS_OK: u16 = 616;
const ESTADISTICAS_EX: u16 = 653;
const ESTADISTICAS_EX_OK: u16 = 654;
const DESCARGA: u16 = 660;
const DESCARGA_OK: u16 = 661;
const VALIDAR: u16 = 662;
const VALIDAR_OK: u16 = 663;
const LANZAR: u16 = 664;
const LANZAR_OK: u16 = 665;
const VERSION: u16 = 668;
const VERSION_OK: u16 = 669;
const TRANSPORTE: u16 = 693;
const RECARGA_INICIO: u16 = 702;
const RECARGA_INICIO_OK: u16 = 703;
const RECARGA_EJECUTAR: u16 = 704;
const SINTONIA_ISDBT: u16 = 776;
const SINTONIA_ISDBT_OK: u16 = 777;
const HAY_SENAL: u16 = 827;
const SIN_SENAL: u16 = 828;

/// Quién recibe en el aparato y quién dice ser el que manda las del sintonizador.
const TAREA: u8 = 11;
const CONTROL_DVB: u8 = 201;
const PARTIDO: u16 = 4;
const CRISTAL: u32 = 12_000_000;
const TODOS_LOS_PID: u16 = 0x2000;
const PAUTA: usize = 240;

const MODO_DVBT: u8 = 4;
const MODO_ISDBT: u8 = 6;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Chip {
    Stellar,
    NovaA,
    NovaB,
    Pele,
    Rio,
}

/// Lo que cambia de una placa a otra: el chip y los firmwares propios.
#[derive(Clone, Copy)]
pub struct Placa {
    pub chip: Chip,
    dvbt: Option<&'static str>,
    isdbt: Option<&'static str>,
}

pub fn placa(fabricante: u16, producto: u16) -> Option<Placa> {
    let p = |chip, dvbt, isdbt| Some(Placa { chip, dvbt, isdbt });
    match (fabricante, producto) {
        (0x187f, 0x0010 | 0x0100) => p(Chip::Stellar, None, None),
        (0x187f, 0x0200) => p(Chip::NovaA, None, None),
        (0x187f, 0x0201 | 0x0202) => p(Chip::NovaB, None, None),
        (0x187f, 0x0500) => p(Chip::Pele, None, None),
        (0x187f, 0x0600) | (0x3275, 0x0080) => p(Chip::Rio, None, None),
        (0x2013, 0x0257) => p(Chip::NovaB, None, None),
        (0x2040, 0x1700) => p(Chip::Stellar, Some("sms1xxx-stellar-dvbt-01.fw"), None),
        (0x2040, 0x1800) => p(Chip::NovaA, Some("sms1xxx-nova-a-dvbt-01.fw"), None),
        (0x2040, 0x1801) => p(Chip::NovaB, Some("sms1xxx-nova-b-dvbt-01.fw"), None),
        (0x2040, 0x2000 | 0x2009 | 0x200a | 0x2010 | 0x2011 | 0x2019) => {
            p(Chip::NovaB, Some("sms1xxx-hcw-55xxx-dvbt-02.fw"), None)
        }
        (
            0x2040,
            0x5500 | 0x5510 | 0x5520 | 0x5530 | 0x5580 | 0x5590 | 0xb900 | 0xb910 | 0xb980 | 0xb990 | 0xc000 | 0xc010
            | 0xc080 | 0xc090 | 0xc0a0 | 0xf5a0,
        ) => p(Chip::NovaB, Some("sms1xxx-hcw-55xxx-dvbt-02.fw"), Some("sms1xxx-hcw-55xxx-isdbt-02.fw")),
        _ => None,
    }
}

impl Placa {
    fn firmware(&self, modo: u8) -> Option<&'static str> {
        if modo == MODO_DVBT {
            self.dvbt.or(match self.chip {
                Chip::Stellar => Some("dvbt_bda_stellar_usb.inp"),
                Chip::NovaA => Some("dvb_nova_12mhz.inp"),
                Chip::NovaB => Some("dvb_nova_12mhz_b0.inp"),
                Chip::Rio => Some("dvb_rio.inp"),
                Chip::Pele => None,
            })
        } else {
            self.isdbt.or(match self.chip {
                Chip::Stellar => None,
                Chip::NovaA => Some("isdbt_nova_12mhz.inp"),
                Chip::NovaB => Some("isdbt_nova_12mhz_b0.inp"),
                Chip::Rio => Some("isdbt_rio.inp"),
                Chip::Pele => Some("isdbt_pele.inp"),
            })
        }
    }
}

/// Un mensaje del aparato.
struct Mensaje<'a> {
    tipo: u16,
    datos: &'a [u8],
}

fn palabra(d: &[u8], desde: usize) -> Option<u32> {
    d.get(desde..)?.first_chunk::<4>().map(|b| u32::from_le_bytes(*b))
}

/// Separa la cabecera. Los chips de la segunda familia parten algunos mensajes
/// dejando los datos alineados más adelante.
fn descifrar(d: &[u8], alineacion: usize) -> Option<Mensaje<'_>> {
    let c = d.first_chunk::<8>()?;
    let tipo = u16::from_le_bytes([c[0], c[1]]);
    let largo = usize::from(u16::from_le_bytes([c[4], c[5]]));
    let banderas = u16::from_le_bytes([c[6], c[7]]);
    let desde = if alineacion != 0 && banderas & PARTIDO != 0 { alineacion + usize::from((banderas >> 8) & 3) } else { 0 };
    let datos = d.get(desde.checked_add(8)?..desde.checked_add(largo)?)?;
    Some(Mensaje { tipo, datos })
}

pub struct Siano {
    u: Box<dyn AparatoUsb>,
    firmware: Firmware,
    placa: Placa,
    interfaz: u8,
    entrada: u8,
    salida: u8,
    /// Bytes que se saltan en los mensajes partidos; 0 en los Stellar.
    alineacion: usize,
    modo: Option<u8>,
    version_rom: u16,
    /// Los identificadores puestos en su filtro.
    pids: Vec<u16>,
    estado: EstadoSenal,
}

impl Siano {
    pub fn abrir(mut u: Box<dyn AparatoUsb>, firmware: Firmware, diario: &mut Diario) -> Result<Siano, Fallo> {
        let placa = placa(u.fabricante(), u.producto())
            .ok_or_else(|| Fallo::no_soportado("esta placa de Siano"))?;
        let interfaces = u.interfaces();
        let primera = interfaces.first().ok_or_else(|| Fallo::protocolo("el aparato no tiene interfaces"))?;
        let interfaz = primera.numero;
        let punto = |entrada| primera.punto(TipoPunto::Bulk, entrada).map(|p| (p.direccion, p.paquete_maximo));
        let (Some((entrada, paquete)), Some((salida, _))) = (punto(true), punto(false)) else {
            return Err(Fallo::protocolo("faltan los puntos bulk del receptor"));
        };
        let en_rom = u.producto() == 0x0010 && u.fabricante() == 0x187f;
        if en_rom && interfaz != 1 {
            return Err(Fallo::no_soportado("esta interfaz del receptor (su firmware se carga por la 1)"));
        }
        u.tomar_interfaz(interfaz).map_err(|e| e.en("tomar la interfaz"))?;
        let _ = u.despejar(entrada);
        let _ = u.despejar(salida);
        if en_rom {
            // El Stellar sin firmware: se le entrega entero y vuelve a aparecer.
            let nombre = "dvbt_bda_stellar_usb.inp";
            let fw = firmware.leer(nombre)?;
            u.escribir(salida, &fw, 1000).map_err(|e| e.en("cargar el firmware del Stellar"))?;
            return Err(Fallo::nuevo(Causa::Ausente, format!("{nombre} cargado: el receptor vuelve a aparecer como otro aparato")));
        }
        let alineacion = if placa.chip == Chip::Stellar { 0 } else { usize::from(paquete).saturating_sub(8) };
        let mut s = Siano {
            u,
            firmware,
            placa,
            interfaz,
            entrada,
            salida,
            alineacion,
            modo: None,
            version_rom: 0,
            pids: Vec::new(),
            estado: EstadoSenal::default(),
        };
        let modo = if placa.chip == Chip::Pele { MODO_ISDBT } else { MODO_DVBT };
        s.poner_modo(modo, diario)?;
        Ok(s)
    }

    fn largo_lectura(&self) -> usize {
        if self.placa.chip == Chip::Stellar { 0x1000 } else { 0x2000 }
    }

    fn enviar(&self, tipo: u16, origen: u8, datos: &[u8]) -> Result<(), Fallo> {
        let largo = u16::try_from(8 + datos.len()).map_err(|_| argumento("mensaje demasiado largo"))?;
        let mut m = Vec::with_capacity(usize::from(largo));
        m.extend_from_slice(&tipo.to_le_bytes());
        m.extend_from_slice(&[origen, TAREA]);
        m.extend_from_slice(&largo.to_le_bytes());
        m.extend_from_slice(&[0, 0]);
        m.extend_from_slice(datos);
        self.u.escribir(self.salida, &m, 1000)
    }

    /// Lo que dicen los mensajes que llegan solos o contestan a las estadísticas.
    fn notar(&mut self, tipo: u16, datos: &[u8]) {
        let isdbt = self.modo == Some(MODO_ISDBT);
        match tipo {
            HAY_SENAL => {
                self.estado.senal = true;
                self.estado.portadora = true;
                self.estado.sincronia = true;
                self.estado.bloqueo = true;
            }
            SIN_SENAL => self.estado = EstadoSenal::default(),
            // Dónde van el enganche de radio, el del demodulador, la relación
            // señal/ruido y la potencia en cada forma de la respuesta.
            ESTADISTICAS_OK if isdbt => self.cifras(datos, 8, 20, 24),
            ESTADISTICAS_OK => {
                self.cifras(datos, 8, 20, 40);
                if self.estado.bloqueo {
                    // En partes de 10^5.
                    self.estado.errores_bit = palabra(datos, 24).map(|b| u64::from(b) * 10_000);
                }
            }
            ESTADISTICAS_EX_OK => self.cifras(datos, 12, 24, 28),
            _ => {}
        }
    }

    fn cifras(&mut self, datos: &[u8], enganches: usize, ruido: usize, potencia: usize) {
        let (Some(radio), Some(demodulador)) = (palabra(datos, enganches), palabra(datos, enganches + 4)) else { return };
        let bloqueo = demodulador != 0;
        let mili = |d: usize| palabra(datos, d).and_then(|v| (v as i32).checked_mul(1000));
        self.estado = EstadoSenal {
            senal: bloqueo || radio != 0,
            portadora: bloqueo || radio != 0,
            sincronia: bloqueo,
            bloqueo,
            potencia_mdbm: mili(potencia),
            ruido_mdb: mili(ruido),
            errores_bit: None,
        };
    }

    /// Lee mensajes hasta el de tipo `esperado`, y devuelve sus datos.
    fn esperar(&mut self, esperado: u16, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let fin = monotonico().saturating_add(i64::from(plazo_ms) * 1_000_000);
        let mut bufer = alloc::vec![0u8; self.largo_lectura()];
        loop {
            let queda = u32::try_from(fin.saturating_sub(monotonico()) / 1_000_000).unwrap_or(0);
            if queda == 0 {
                return Err(Fallo::plazo(&format!("la respuesta {esperado} del receptor")));
            }
            let n = self.u.leer(self.entrada, &mut bufer, queda)?;
            let Some(m) = bufer.get(..n).and_then(|d| descifrar(d, self.alineacion)) else { continue };
            if m.tipo == TRANSPORTE {
                continue;
            }
            self.notar(m.tipo, m.datos);
            if m.tipo == esperado {
                return Ok(m.datos.to_vec());
            }
        }
    }

    fn pedir(&mut self, tipo: u16, origen: u8, datos: &[u8], respuesta: u16) -> Result<Vec<u8>, Fallo> {
        self.enviar(tipo, origen, datos)?;
        self.esperar(respuesta, 2000)
    }

    /// (modo cargado, modos que sabe, versión de la ROM).
    fn version(&mut self) -> Result<(u8, u8, u16), Fallo> {
        let r = match self.pedir(VERSION, 0, &[], VERSION_OK) {
            Ok(r) => r,
            // Puede estar aún arrancando.
            Err(e) if e.causa == Causa::PlazoVencido => self.pedir(VERSION, 0, &[], VERSION_OK)?,
            Err(e) => return Err(e),
        };
        let (Some(&modo), Some(&sabe), Some(&mayor), Some(&menor)) = (r.get(4), r.get(5), r.get(10), r.get(11)) else {
            return Err(Fallo::protocolo("respuesta de versión demasiado corta"));
        };
        Ok((modo, sabe, u16::from_be_bytes([mayor, menor])))
    }

    /// Carga el firmware en un chip de la segunda familia.
    fn cargar(&mut self, nombre: &str, con_firmware: bool) -> Result<(), Fallo> {
        let fw = self.firmware.leer(nombre)?;
        let (Some(largo), Some(inicio)) = (palabra(&fw, 4), palabra(&fw, 8)) else {
            return Err(Fallo::protocolo(format!("{nombre} es demasiado corto")));
        };
        let cuerpo = fw.get(12..).filter(|c| !c.is_empty()).ok_or_else(|| Fallo::protocolo(format!("{nombre} no trae nada")))?;
        let mut direccion = inicio;
        if con_firmware {
            self.pedir(RECARGA_INICIO, 0, &[], RECARGA_INICIO_OK).map_err(|e| e.en("preparar la recarga"))?;
            direccion = palabra(cuerpo, 20).ok_or_else(|| Fallo::protocolo(format!("{nombre} es demasiado corto")))?;
        }
        // Se mandan tantos bytes como mide el archivo, con ceros tras el cuerpo.
        let mut todo = cuerpo.to_vec();
        todo.resize(fw.len(), 0);
        for trozo in todo.chunks(PAUTA) {
            let mut m = Vec::with_capacity(4 + trozo.len());
            m.extend_from_slice(&direccion.to_le_bytes());
            m.extend_from_slice(trozo);
            self.pedir(DESCARGA, 0, &m, DESCARGA_OK).map_err(|e| e.en(&format!("cargar {nombre}")))?;
            direccion = direccion.wrapping_add(trozo.len() as u32);
        }
        let mut m = Vec::new();
        for v in [inicio, largo, 0] {
            m.extend_from_slice(&v.to_le_bytes());
        }
        self.pedir(VALIDAR, 0, &m, VALIDAR_OK).map_err(|e| e.en(&format!("validar {nombre}")))?;
        if con_firmware {
            self.enviar(RECARGA_EJECUTAR, 0, &[])?;
        } else {
            let mut m = Vec::new();
            // Dirección, prioridad, pila, parámetro e identificador de tarea.
            for v in [inicio, 6, 0x200, 0, 4] {
                m.extend_from_slice(&v.to_le_bytes());
            }
            self.pedir(LANZAR, 0, &m, LANZAR_OK).map_err(|e| e.en(&format!("arrancar {nombre}")))?;
        }
        espera::pausa_ms(400);
        Ok(())
    }

    fn poner_modo(&mut self, modo: u8, diario: &mut Diario) -> Result<(), Fallo> {
        if self.modo == Some(modo) {
            return Ok(());
        }
        let nombre = self.placa.firmware(modo).ok_or_else(|| Fallo::no_soportado("ese sistema en este receptor de Siano"))?;
        if self.placa.chip != Chip::Stellar {
            let (cargado, sabe, rom) = self.version().map_err(|e| e.en("preguntar la versión"))?;
            self.version_rom = rom;
            diario.anotar(format!("receptor con ROM {rom:#06x}, modo {cargado}, modos {sabe:#04x}"));
            if cargado != modo && sabe & (1 << modo) == 0 {
                self.cargar(nombre, cargado != 0xff)?;
                diario.anotar(format!("{nombre} cargado"));
            }
        }
        self.pedir(INICIAR, 0, &u32::from(modo).to_le_bytes(), INICIAR_OK).map_err(|e| e.en("iniciar el modo"))?;
        self.modo = Some(modo);
        self.pids.clear();
        Ok(())
    }

    /// Deja en el filtro del aparato exactamente `quiere`.
    fn poner_pids(&mut self, quiere: &[u16]) -> Result<(), Fallo> {
        let sobran: Vec<u16> = self.pids.iter().copied().filter(|p| !quiere.contains(p)).collect();
        for pid in sobran {
            self.enviar(QUITAR_PID, CONTROL_DVB, &u32::from(pid).to_le_bytes())?;
            self.pids.retain(|&p| p != pid);
        }
        for &pid in quiere {
            if !self.pids.contains(&pid) {
                self.enviar(AGREGAR_PID, CONTROL_DVB, &u32::from(pid).to_le_bytes())?;
                self.pids.push(pid);
            }
        }
        Ok(())
    }
}

impl Puente for Siano {
    fn usb(&self) -> &dyn AparatoUsb {
        self.u.as_ref()
    }

    fn usb_mut(&mut self) -> &mut dyn AparatoUsb {
        self.u.as_mut()
    }

    fn frontales(&self) -> Vec<InfoFrontal> {
        let sistemas: Vec<Sistema> = [(Sistema::DvbT, MODO_DVBT), (Sistema::IsdbT, MODO_ISDBT)]
            .into_iter()
            .filter(|(_, m)| self.placa.firmware(*m).is_some())
            .map(|(s, _)| s)
            .collect();
        alloc::vec![InfoFrontal {
            nombre: String::from("Siano SMS1xxx"),
            sistemas,
            frecuencia_min_hz: 44_250_000,
            frecuencia_max_hz: 867_250_000,
        }]
    }

    fn sintonizar(&mut self, _frontal: usize, p: &Parametros, diario: &mut Diario) -> Result<(), Fallo> {
        let modo = match p.sistema {
            Sistema::DvbT => MODO_DVBT,
            Sistema::IsdbT => MODO_ISDBT,
            s => return Err(Fallo::no_soportado(&format!("{s:?} en un receptor de Siano"))),
        };
        let hz = u32::try_from(p.frecuencia_hz).map_err(|_| argumento("frecuencia fuera de rango"))?;
        self.poner_pids(&[])?;
        self.poner_modo(modo, diario)?;
        self.estado = EstadoSenal::default();
        let mut m = Vec::new();
        if modo == MODO_DVBT {
            let banda: u32 = match p.ancho_hz {
                8_000_000 => 0,
                7_000_000 => 1,
                6_000_000 => 2,
                a => return Err(argumento(format!("el receptor recibe canales de 6, 7 u 8 MHz, no de {a} Hz"))),
            };
            for v in [hz, banda, CRISTAL] {
                m.extend_from_slice(&v.to_le_bytes());
            }
            self.pedir(SINTONIA_DVBT, CONTROL_DVB, &m, SINTONIA_DVBT_OK)?;
        } else {
            // Trece segmentos los reciben Pele y Rio; los demás, uno.
            let segmentos: u32 = if matches!(self.placa.chip, Chip::Pele | Chip::Rio) { 8 } else { 4 };
            for v in [hz, segmentos, CRISTAL, 0] {
                m.extend_from_slice(&v.to_le_bytes());
            }
            self.pedir(SINTONIA_ISDBT, CONTROL_DVB, &m, SINTONIA_ISDBT_OK)?;
        }
        Ok(())
    }

    fn estado(&mut self, _frontal: usize, emitiendo: bool) -> Result<EstadoSenal, Fallo> {
        if self.modo.is_none() {
            return Ok(EstadoSenal::default());
        }
        let (pedido, respuesta) = if self.modo == Some(MODO_ISDBT) && self.version_rom >= 0x800 {
            (ESTADISTICAS_EX, ESTADISTICAS_EX_OK)
        } else {
            (ESTADISTICAS, ESTADISTICAS_OK)
        };
        if emitiendo {
            // La respuesta llega entre el transporte y la anota `recibir`.
            self.enviar(pedido, CONTROL_DVB, &[])?;
        } else {
            self.pedir(pedido, CONTROL_DVB, &[], respuesta)?;
        }
        Ok(self.estado)
    }

    fn filtrar(&mut self, _frontal: usize, pids: Option<&[u16]>) -> Result<bool, Fallo> {
        match pids {
            Some(l) if l.len() <= 32 => self.poner_pids(l)?,
            _ => self.poner_pids(&[TODOS_LOS_PID])?,
        }
        Ok(true)
    }

    fn toma(&self, _frontal: usize) -> Result<Toma, Fallo> {
        Ok(Toma { punto: self.entrada, interfaz: self.interfaz, alternativa: None, forma: Forma::Bulk(self.largo_lectura()), cola: 10 })
    }

    fn encender(&mut self, _frontal: usize) -> Result<(), Fallo> {
        // Sin filtros el aparato no entrega nada.
        if self.pids.is_empty() {
            self.poner_pids(&[TODOS_LOS_PID])?;
        }
        Ok(())
    }

    fn apagar(&mut self, _frontal: usize) -> Result<(), Fallo> {
        self.poner_pids(&[])
    }

    fn recibir(&mut self, datos: Vec<u8>) -> Vec<u8> {
        let Some(m) = descifrar(&datos, self.alineacion) else { return Vec::new() };
        if m.tipo == TRANSPORTE {
            return m.datos.to_vec();
        }
        self.notar(m.tipo, m.datos);
        Vec::new()
    }

    fn dormir(&mut self) -> Result<(), Fallo> {
        self.modo = None;
        self.estado = EstadoSenal::default();
        self.pids.clear();
        Ok(())
    }

    fn despertar(&mut self, diario: &mut Diario) -> Result<(), Fallo> {
        let modo = if self.placa.chip == Chip::Pele { MODO_ISDBT } else { MODO_DVBT };
        self.poner_modo(modo, diario)
    }

    fn describir(&self) -> String {
        format!(
            "Siano {:04x}:{:04x}, ROM {:#06x}, modo {:?}, {} filtros",
            self.u.fabricante(),
            self.u.producto(),
            self.version_rom,
            self.modo,
            self.pids.len()
        )
    }
}
