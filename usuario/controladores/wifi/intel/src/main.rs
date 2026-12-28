//! Módulo de los wifi Intel de la serie 7000 en adelante, del 7260 al BE211,
//! sueltos en una ranura (PCIe) o repartidos con el chipset (CNVi).
//!
//! El camino al chip —registros, colas, carga del firmware— es del crate común
//! `intel-wifi`. Aquí está lo que se habla con el firmware: `chip.rs` tiene el
//! estado y los demás archivos una parte cada uno. Lo de 7000 a 9000 va en
//! `viejo/`; de 22000 en adelante, en el resto.

#![no_std]
#![no_main]

extern crate alloc;

mod amsdu;
mod antenas;
mod baliza;
mod buscar;
mod capacidades;
mod chip;
mod dicho;
mod energia;
mod enlaces;
mod envio;
mod estaciones;
mod modelos;
mod nvm;
mod plataforma;
mod recepcion;
mod region;
mod tlc;
mod vela;
mod viejo;
mod vida;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::fallo::Causa;
use controlador::buses::concesion::{PCI_CON_FIRMWARE, PciConFirmware};
use controlador::familias::wifi::{
    Despertar,
    AccionBa, Ahorro, Baliza, Buscar, Canal, Capacidades, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Interfaz,
    Interruptor, Mac, MedidasEstacion, Modo, Novedades, Ocupacion, Region, UsoClave, Wifi,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{AparatoModulo, Avisos, Contexto, Fallo, Regla};
use intel_wifi::tasas::Escrita;
use intel_wifi::{INTEL, Transporte, Ucode};

use chip::Chip;
use modelos::{Modelo, mac_de};
use plataforma::Plataforma;

/// El aviso de la interrupción, el único que usa; también se lo manda a sí mismo.
const AVISO: u32 = 0;
/// Tramas que se entregan de una vez.
const TANDA: usize = 256;
/// Una cola que no avanza en ese tiempo es de un firmware colgado.
const ATASCO: i64 = 10_000_000_000;

/// Cada chip, solo o con lo que el firmware del equipo dice de él: el servicio
/// entrega lo segundo a quien lo pide.
macro_rules! chips {
    ($($id:literal = $texto:literal),* $(,)?) => {
        &[$(Regla::otro(PCI_CON_FIRMWARE, $texto), Regla::pci(INTEL, $id)),*]
    };
}

controlador::modulo! {
    nombre: "ctl-wifi-intel",
    familia: Wifi,
    reglas: chips![
        // Serie 7000.
        0x08b1 = "8086:08b1",
        0x08b2 = "8086:08b2",
        0x08b3 = "8086:08b3",
        0x08b4 = "8086:08b4",
        0x3165 = "8086:3165",
        0x3166 = "8086:3166",
        0x24fb = "8086:24fb",
        0x095a = "8086:095a",
        0x095b = "8086:095b",
        // 8000.
        0x24f3 = "8086:24f3",
        0x24f4 = "8086:24f4",
        0x24f5 = "8086:24f5",
        0x24f6 = "8086:24f6",
        0x24fd = "8086:24fd",
        // 9000.
        0x2526 = "8086:2526",
        0x271b = "8086:271b",
        0x271c = "8086:271c",
        0x30dc = "8086:30dc",
        0x31dc = "8086:31dc",
        0x9df0 = "8086:9df0",
        0xa370 = "8086:a370",
        // Wifi 6.
        0x02f0 = "8086:02f0",
        0x06f0 = "8086:06f0",
        0x34f0 = "8086:34f0",
        0x3df0 = "8086:3df0",
        0x4df0 = "8086:4df0",
        0x43f0 = "8086:43f0",
        0xa0f0 = "8086:a0f0",
        0x2723 = "8086:2723",
        0x2725 = "8086:2725",
        0x7a70 = "8086:7a70",
        0x7af0 = "8086:7af0",
        0x51f0 = "8086:51f0",
        0x51f1 = "8086:51f1",
        0x54f0 = "8086:54f0",
        0x7f70 = "8086:7f70",
        0x2729 = "8086:2729",
        0x7e40 = "8086:7e40",
        // Wifi 7.
        0x272b = "8086:272b",
        0xa840 = "8086:a840",
        0x7740 = "8086:7740",
        0x4d40 = "8086:4d40",
        0xe440 = "8086:e440",
        0xe340 = "8086:e340",
        0xd340 = "8086:d340",
        0x6e70 = "8086:6e70",
        0xd240 = "8086:d240",
        0x9327 = "8086:9327",
    ],
    firmware: &["iwlwifi-*.ucode", "iwlwifi-*.pnvm"],
    iniciar: iniciar,
}

struct Modulo {
    c: Chip,
    avisos: Avisos,
    /// Ya se mandó un aviso para seguir recogiendo.
    avisado: bool,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorWifi>, Fallo> {
    let Contexto { aparato, avisos, firmware, mut diario, .. } = contexto;
    let (aparato, plataforma) = match aparato {
        AparatoModulo::Otro { bus, conexion } if bus == PCI_CON_FIRMWARE => {
            let p = conexion.downcast::<PciConFirmware>().map_err(|_| Fallo::protocolo("el servicio entregó otra cosa en vez de la función PCI y su equipo"))?;
            let (aparato, plataforma, fallos) = Plataforma::separar(*p);
            for f in fallos {
                diario.avisar(format!("límites del equipo: {}", f));
            }
            (aparato, plataforma)
        }
        otro => {
            diario.avisar("quien lo entregó no dijo nada del equipo: no se saben sus límites de potencia");
            (otro.pci()?, Plataforma::default())
        }
    };
    let ids = aparato.config_leer(0, 4).map_err(|e| Fallo::sistema("leer los identificadores del aparato", e))? as u32;
    let dispositivo = (ids >> 16) as u16;
    let mac = mac_de(dispositivo).ok_or_else(|| Fallo::no_soportado(&format!("el wifi Intel {:04x}", dispositivo)))?;
    let mut t = Transporte::nuevo(aparato, &avisos, AVISO, mac, viejo::trato())?;
    let modelo = Modelo::de(&t, dispositivo)?;
    diario.anotar(format!(
        "{} ({:04x}, subsistema {:04x}), revisión {:#x}, radio {:#x}, interrupción {}",
        modelo.nombre,
        dispositivo,
        t.subsistema(),
        t.id.revision,
        t.id.radio,
        t.modo_interrupcion()
    ));

    // El más nuevo que haya y se entienda.
    let mut hallado = Err(Fallo::nuevo(Causa::FaltaFirmware, format!("falta {}", modelo.firmware.join(" o "))));
    for nombre in &modelo.firmware {
        match firmware.leer(nombre).and_then(|d| Ucode::leer(nombre, d)) {
            Ok(u) => {
                hallado = Ok(u);
                break;
            }
            Err(f) => {
                diario.anotar(format!("{}: {}", nombre, f));
                if f.causa != Causa::FaltaFirmware {
                    hallado = Err(f);
                }
            }
        }
    }
    let u = hallado?;
    for a in &u.avisos {
        diario.anotar(a.clone());
    }
    t.trato = if mac.gen2() { vida::trato(&u) } else { viejo::trato() };

    let mut c = Chip {
        t,
        m: modelo,
        archivos: firmware,
        diario,
        u,
        nvm: Default::default(),
        plataforma,
        caps: Default::default(),
        escrita: Escrita::V1,
        recortado: false,
        encendida: false,
        corre: false,
        dormido: false,
        tapada: false,
        enfriar: 0,
        reintento: 0,
        caidas: Vec::new(),
        motivo: String::new(),
        region: Region::default(),
        pais: *b"00",
        fuente_pais: 0,
        contextos: Default::default(),
        interfaces: Vec::new(),
        estaciones: Vec::new(),
        busca: None,
        dichos: Vec::new(),
        fifos: Default::default(),
        vela: None,
        en_vela: false,
        sin_ebs: false,
        filtro: Filtro::default(),
        antenas_tx: 0,
        antenas_rx: 0,
        alterna: 0,
        rts: None,
        llenas: 0,
        ocupacion: Vec::new(),
        bluetooth: false,
        temperatura: None,
        fisica: Vec::new(),
        ampdu: 0,
        ampdu_bit: None,
        antenas: Default::default(),
        viejo: viejo::Viejo::default(),
        cuenta: Contadores::default(),
        aire: Novedades::default(),
    };
    c.elegir_antenas();
    for l in c.plataforma.leer() {
        c.diario.anotar(l);
    }
    let letrero = c.letrero();
    c.diario.anotar(format!("firmware {}", letrero));

    // Un primer arranque, para saber qué trae y qué puede; luego espera apagado.
    if let Err(f) = c.arrancar(true) {
        c.recoger_notas();
        for l in c.t.volcar() {
            c.diario.avisar(l);
        }
        c.recoger_notas();
        let como: Vec<String> = c.diario.lineas().iter().rev().take(12).rev().cloned().collect();
        return Err(Fallo::nuevo(f.causa, format!("arrancar {}: {}. {}", c.letrero(), f, como.join("; "))));
    }
    c.t.parar()?;
    c.recoger_notas();
    c.olvidar();
    c.aire = Novedades::default();
    c.tapada = !c.t.radio_permitida();
    if c.tapada {
        c.diario.anotar("el interruptor de radio la tiene apagada");
    }
    Ok(Box::new(Modulo { c, avisos, avisado: false }))
}

impl Modulo {
    /// Hace algo con el firmware y, si lo dejó caído, lo levanta.
    fn con<T>(&mut self, que: impl FnOnce(&mut Chip) -> Result<T, Fallo>) -> Result<T, Fallo> {
        let c = &mut self.c;
        if c.t.ausente {
            return Err(Fallo::ausente(c.m.nombre));
        }
        if c.dormido || !c.corre {
            return Err(Fallo::nuevo(Causa::Suspendido, format!("{}: la radio está apagada{}", c.m.nombre, if c.motivo.is_empty() { String::new() } else { format!(" ({})", c.motivo) })));
        }
        let hecho = que(c);
        if let Err(f) = &hecho {
            c.diario.anotar(format!("{}", f));
        }
        c.cerrar();
        self.seguir();
        hecho
    }

    /// Mientras se espera la respuesta de una orden llegan otras cosas: se recogen
    /// en el próximo aviso, que se manda aquí.
    fn seguir(&mut self) {
        let a = &self.c.aire;
        let hay = !a.tramas.is_empty() || !a.enviadas.is_empty() || !a.eventos.is_empty() || a.hay_lugar != 0;
        if (hay || self.c.t.hay_recibidos()) && !self.avisado && !self.c.dormido {
            self.avisado = self.avisos.avisar(AVISO, [0; 4]).is_ok();
        }
    }

    fn entregar(&mut self) -> Novedades {
        core::mem::take(&mut self.c.aire)
    }

    /// Mira el interruptor y, si cambió, avisa.
    fn mirar_interruptor(&mut self) {
        let c = &mut self.c;
        let tapada = !c.t.radio_permitida();
        if tapada == c.tapada {
            return;
        }
        c.tapada = tapada;
        c.diario.anotar(if tapada { "el interruptor apagó la radio" } else { "el interruptor volvió a dejar la radio" });
        if tapada {
            if c.corre {
                let _ = c.t.parar();
            }
            c.olvidar();
        }
        c.evento(Evento::Interruptor(Interruptor { apagada: tapada }));
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        let c = &self.c;
        let mut l = Vec::from([
            format!("{} ({:04x}), revisión {:#x}, radio {:#x}", c.m.nombre, c.m.dispositivo, c.t.id.revision, c.t.id.radio),
            format!("firmware {}", c.letrero()),
            format!(
                "{}, {} {}, antenas de envío {:#x} y de recepción {:#x}, interrupción {}",
                if c.t.ausente {
                    "ya no está"
                } else if c.dormido {
                    "suspendido"
                } else if c.corre {
                    "encendido"
                } else {
                    "apagado"
                },
                "región",
                c.pais.iter().map(|b| char::from(*b)).collect::<String>(),
                c.antenas_tx,
                c.antenas_rx,
                c.t.modo_interrupcion()
            ),
            c.salud(),
            c.plataforma.resumen(),
        ]);
        for r in c.contextos.iter().filter_map(|r| r.puesto) {
            l.push(format!("canal {}", r.texto()));
        }
        for i in &c.interfaces {
            for e in &i.enlaces {
                l.push(format!(
                    "interfaz {} ({}), enlace {}: {}, última baliza a {} dBm",
                    i.i.id,
                    match i.i.modo {
                        Modo::Estacion => "estación",
                        Modo::PuntoAcceso => "punto de acceso",
                        Modo::Monitor => "monitor",
                    },
                    e.datos.id,
                    if e.activo { "encendido" } else { "apagado" },
                    e.senal
                ));
            }
        }
        l.extend(c.contar_estaciones());
        if !c.caidas.is_empty() {
            l.push(format!("el firmware se cayó {} veces en el último minuto en que falló", c.caidas.len()));
        }
        l.join("\n")
    }

    fn diario(&self) -> Vec<String> {
        self.c.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.c.t.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let c = &mut self.c;
        let mut notas = Vec::new();
        let (vela, dichas) = c.dormir_en_vela();
        notas.extend(dichas);
        let en_vela = vela.is_some();
        if let Some(n) = vela {
            notas.push(n);
        } else if c.corre {
            notas.push(format!("{}: se apaga; al despertar se vuelve a cargar el firmware", c.m.nombre));
        }
        c.dormido = true;
        if !en_vela && let Err(f) = c.t.irse() {
            notas.push(format!("{}: {}", c.m.nombre, f));
        }
        c.recoger_notas();
        c.olvidar();
        c.aire = Novedades::default();
        self.avisado = false;
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let c = &mut self.c;
        let mut notas = Vec::new();
        match c.dejar_vela() {
            Some(Ok(true)) => notas.push(format!("{}: el wifi despertó al equipo", c.m.nombre)),
            Some(Err(f)) => notas.push(format!("{}: al dejar de velar: {}", c.m.nombre, f)),
            _ => {}
        }
        c.t.aparato().bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus al despertar", e))?;
        let _ = c.t.aparato().config_escribir(0x41, 1, 0);
        c.t.comprobar_presencia()?;
        c.dormido = false;
        c.enfriar = 0;
        c.reintento = 0;
        // Deja vigilado el interruptor aunque no se vaya a encender.
        c.t.parar()?;
        c.tapada = !c.t.radio_permitida();
        if c.encendida && !c.tapada {
            c.motivo = String::from("la máquina durmió");
            c.arrancar(false).map_err(|f| f.en("volver a cargar el firmware al despertar"))?;
            let motivo = core::mem::take(&mut c.motivo);
            c.evento(Evento::Rearrancado { motivo });
            notas.push(format!("{}: firmware {} cargado otra vez", c.m.nombre, c.letrero()));
        } else if c.tapada {
            c.evento(Evento::Interruptor(Interruptor { apagada: true }));
        }
        self.avisado = false;
        self.seguir();
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorWifi for Modulo {
    fn chip(&self) -> String {
        format!("{}, firmware {}", self.c.m.nombre, self.c.letrero())
    }

    fn mac(&self) -> Mac {
        self.c.nvm.mac
    }

    fn capacidades(&self) -> Capacidades {
        self.c.caps.clone()
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        let c = &mut self.c;
        if c.t.ausente {
            return Err(Fallo::ausente(c.m.nombre));
        }
        if c.dormido {
            return Err(Fallo::nuevo(Causa::Suspendido, "la máquina está durmiendo"));
        }
        c.encendida = true;
        if c.corre {
            return Ok(());
        }
        c.tapada = !c.t.radio_permitida();
        if c.tapada {
            return Err(Fallo::nuevo(Causa::Rechazado, "el interruptor de radio la tiene apagada"));
        }
        if c.enfriar != 0 {
            // Se prende sola y avisa cuando se enfríe.
            return Err(Fallo::nuevo(Causa::Suspendido, "se apagó por calor y se está enfriando"));
        }
        c.motivo.clear();
        if let Err(f) = c.arrancar(false) {
            c.recoger_notas();
            for l in c.t.volcar() {
                c.diario.avisar(l);
            }
            let _ = c.t.parar();
            c.olvidar();
            c.encendida = false;
            return Err(f.en("encender"));
        }
        self.seguir();
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        let c = &mut self.c;
        c.encendida = false;
        c.reintento = 0;
        c.motivo.clear();
        if !c.corre {
            return Ok(());
        }
        let salida = c.t.parar();
        c.recoger_notas();
        c.olvidar();
        salida
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Novedades {
        self.avisado = false;
        if self.c.t.ausente || self.c.dormido {
            return self.entregar();
        }
        self.c.cuenta.interrupciones = self.c.cuenta.interrupciones.wrapping_add(1);
        let causas = match self.c.t.atender() {
            Ok(k) => k,
            Err(f) => {
                self.c.diario.avisar(format!("atender la interrupción: {}", f));
                return self.entregar();
            }
        };
        if causas.interruptor {
            self.mirar_interruptor();
        }
        let c = &mut self.c;
        if c.corre {
            // Lo que alcanzó a decir antes de caerse también vale.
            c.recoger_todo(TANDA);
            if causas.calor {
                let grados = c.temperatura.unwrap_or(0);
                c.apagar_por_calor(grados);
            } else if causas.error() && c.corre {
                c.levantar(String::from(if causas.error_top {
                    "la parte que comparte con el Bluetooth"
                } else if causas.error_chip {
                    "error del chip"
                } else {
                    "error del firmware"
                }));
            }
        }
        c.cerrar();
        let quedan = c.t.hay_recibidos();
        let n = self.entregar();
        if quedan {
            self.seguir();
        }
        n
    }

    fn revisar(&mut self) -> Novedades {
        if self.c.dormido || self.c.t.ausente {
            return self.entregar();
        }
        if let Err(f) = self.c.t.comprobar_presencia() {
            self.c.diario.avisar(format!("{}", f));
            return self.entregar();
        }
        self.mirar_interruptor();
        let ahora = monotonico();
        let c = &mut self.c;
        if c.enfriar != 0 && ahora >= c.enfriar {
            c.enfriar = 0;
            c.reintento = 0;
            c.volver();
        } else if c.reintento != 0 && ahora >= c.reintento {
            c.reintento = 0;
            c.volver();
        } else if c.corre {
            // Lo que un punto le guarda a una estación dormida puede esperar mucho.
            let punto = c.interfaces.iter().any(|i| i.i.modo == Modo::PuntoAcceso);
            if let Some(n) = c.t.atascada(ATASCO).filter(|_| !punto) {
                c.levantar(format!("la cola {} no avanza desde hace 10 s", n));
            } else {
                if !c.nuevo() {
                    c.revisar_viejo(ahora);
                }
                c.revisar_antenas();
            }
        }
        c.cerrar();
        self.entregar()
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        let hecho = self.c.enviar(envio);
        self.c.cerrar();
        self.seguir();
        hecho
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        self.con(|c| {
            if let Ok(i) = c.inter(interfaz.id) {
                if c.interfaces[i].i == *interfaz {
                    return Ok(());
                }
                c.deshacer_interfaz(interfaz.id)?;
            }
            c.hacer_interfaz(interfaz)
        })
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        self.con(|c| c.deshacer_interfaz(id))
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        self.con(|c| c.hacer_contexto(id, canal))
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.con(|c| c.deshacer_contexto(id))
    }

    fn ligar_contexto(&mut self, interfaz: u8, enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        self.con(|c| c.ligar(interfaz, enlace, contexto))
    }

    fn proteger(&mut self, interfaz: u8, enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        self.con(|c| c.reservar(interfaz, enlace, mhz, ms))
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        // El límite de cada canal lo aplica el firmware o llega con el enlace.
        self.c.region = region.clone();
        Ok(())
    }

    fn fijar_potencia(&mut self, interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.con(|c| {
            let i = c.inter(interfaz)?;
            for e in 0..c.interfaces[i].enlaces.len() {
                c.interfaces[i].enlaces[e].datos.potencia = dbm;
                c.poner_potencia(i, e, dbm)?;
            }
            Ok(())
        })
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        self.con(|c| {
            if !c.interfaces.is_empty() {
                return Err(Fallo::nuevo(Causa::Argumento, "las antenas se eligen sin interfaces puestas"));
            }
            let antes = (c.antenas_tx, c.antenas_rx);
            c.elegir_antenas();
            if tx & c.antenas_tx == 0 || rx & c.antenas_rx == 0 {
                let hay = (c.antenas_tx, c.antenas_rx);
                (c.antenas_tx, c.antenas_rx) = antes;
                return Err(Fallo::nuevo(Causa::Argumento, format!("el chip tiene las antenas {:#x} de envío y {:#x} de recepción", hay.0, hay.1)));
            }
            c.antenas_tx &= tx;
            c.antenas_rx &= rx;
            c.t.parar()?;
            c.olvidar();
            c.arrancar(false)?;
            c.armar_capacidades();
            Ok(())
        })
    }

    fn fijar_umbrales(&mut self, rts: Option<u16>, fragmentar: Option<u16>) -> Result<(), Fallo> {
        self.c.rts = rts;
        if fragmentar.is_some() {
            return Err(Fallo::no_soportado("partir las tramas en el firmware"));
        }
        Ok(())
    }

    fn ocupacion(&mut self) -> Vec<Ocupacion> {
        self.c.ocupacion.clone()
    }

    fn buscar(&mut self, que: &Buscar) -> Result<(), Fallo> {
        self.con(|c| c.empezar_busqueda(que))
    }

    fn cancelar_busqueda(&mut self, _interfaz: u8) -> Result<(), Fallo> {
        self.con(|c| c.cortar_busqueda())
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.con(|c| c.ajustar_enlace(interfaz, enlace, cambios))
    }

    fn estacion(&mut self, estacion: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.con(|c| c.poner_estacion(estacion, estado))
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.con(|c| c.sacar_estacion(id))
    }

    fn activar_enlaces(&mut self, interfaz: u8, enlaces: u16) -> Result<(), Fallo> {
        self.con(|c| c.elegir_enlaces(interfaz, enlaces))
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        self.con(|c| c.poner_llave(clave))
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.con(|c| c.sacar_llave(interfaz, estacion, enlace, indice))
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        self.con(|c| c.agregar(estacion, tid, que))
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.con(|c| c.poner_ahorro(interfaz, como))
    }

    fn medidas(&mut self, estacion: u16) -> Option<MedidasEstacion> {
        let k = self.c.esta(estacion).ok()?;
        let s = &self.c.estaciones[k];
        let quieta = if s.ultima == 0 { 0 } else { monotonico().saturating_sub(s.ultima) / 1_000_000 };
        Some(MedidasEstacion { sin_actividad_ms: quieta.clamp(0, i64::from(u32::MAX)) as _, ..s.m })
    }

    fn vaciar(&mut self, interfaz: u8, tirar: bool) {
        if self.c.corre && !self.c.dormido && !self.c.t.ausente {
            self.c.vaciar_interfaz(interfaz, tirar);
            self.c.cerrar();
            self.seguir();
        }
    }

    fn fijar_baliza(&mut self, interfaz: u8, enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.con(|c| c.poner_baliza(interfaz, enlace, baliza))
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.con(|c| c.marcar_tim(interfaz, aid, hay))
    }

    fn cambiar_canal(&mut self, interfaz: u8, enlace: u8, _canal: &Canal, cuenta: u8, callar: bool) -> Result<(), Fallo> {
        self.con(|c| c.anunciar_cambio(interfaz, enlace, cuenta, callar))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        // El monitor ya lo recibe todo; las demás, lo que su modo necesita.
        self.c.filtro = *filtro;
        Ok(())
    }

    fn contadores(&self) -> Contadores {
        self.c.cuenta.clone()
    }

    fn interruptor(&mut self) -> Interruptor {
        if !self.c.dormido && !self.c.t.ausente {
            self.c.tapada = !self.c.t.radio_permitida();
        }
        Interruptor { apagada: self.c.tapada }
    }

    fn despertar_con(&mut self, que: &Despertar) -> Result<(), Fallo> {
        self.con(|c| c.preparar_vela(que))
    }
}
