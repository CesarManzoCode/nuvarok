//! Módulo de los wifi Intel anteriores a la serie 7000: 5100, 5300, 5150, 5350,
//! 1000, 100, 6200, 6300, 6205, 1030, 6230, 6235, 130, 6250, 6150, 2200, 2230, 105 y
//! 135. Son chips de 802.11n sueltos en una ranura (PCIe).
//!
//! El camino al chip —registros, colas, carga del firmware— es del crate común
//! `intel-wifi`. Aquí está lo que se habla con su firmware, que se llama DVM:
//! `chip.rs` tiene el estado y los demás archivos una parte cada uno.

#![no_std]
#![no_main]

extern crate alloc;

mod ajuste;
mod arranque;
mod baliza;
mod bluetooth;
mod buscar;
mod capacidades;
mod chip;
mod claves;
mod energia;
mod envio;
mod estaciones;
mod fabrica;
mod modelos;
mod recepcion;
mod redes;
mod volcado;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::fallo::Causa;
use controlador::familias::wifi::{
    AccionBa, Ahorro, Baliza, Buscar, Canal, Capacidades, Clave, Contadores, ControladorWifi, Enlace, Envio, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Interfaz,
    Interruptor, Mac, MedidasEstacion, Modo, Novedades, Region, UsoClave, Wifi,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Avisos, Contexto, Fallo, Regla};
use intel_wifi::{Clase, INTEL, Transporte, Ucode};

use arranque::trato;
use chip::{BSS, Chip, PAN};
use fabrica::Fabrica;
use modelos::Modelo;

/// El aviso de la interrupción, el único que usa; también se lo manda a sí mismo.
const AVISO: u32 = 0;
/// Tramas que se entregan de una vez.
const TANDA: usize = 256;
/// Una cola que no avanza en ese tiempo es de un firmware colgado.
const ATASCO: i64 = 10_000_000_000;

controlador::modulo! {
    nombre: "ctl-wifi-intel-dvm",
    familia: Wifi,
    reglas: &[
        // Serie 5000.
        Regla::pci(INTEL, 0x4232),
        Regla::pci(INTEL, 0x4237),
        Regla::pci(INTEL, 0x4235),
        Regla::pci(INTEL, 0x4236),
        Regla::pci(INTEL, 0x423a),
        Regla::pci(INTEL, 0x423b),
        Regla::pci(INTEL, 0x423c),
        Regla::pci(INTEL, 0x423d),
        // 6000.
        Regla::pci(INTEL, 0x422b),
        Regla::pci(INTEL, 0x4238),
        Regla::pci(INTEL, 0x422c),
        Regla::pci(INTEL, 0x4239),
        Regla::pci(INTEL, 0x0082),
        Regla::pci(INTEL, 0x0085),
        Regla::pci(INTEL, 0x008a),
        Regla::pci(INTEL, 0x008b),
        Regla::pci(INTEL, 0x0090),
        Regla::pci(INTEL, 0x0091),
        Regla::pci(INTEL, 0x0896),
        Regla::pci(INTEL, 0x0897),
        Regla::pci(INTEL, 0x088e),
        Regla::pci(INTEL, 0x088f),
        Regla::pci(INTEL, 0x0087),
        Regla::pci(INTEL, 0x0089),
        Regla::pci(INTEL, 0x0885),
        Regla::pci(INTEL, 0x0886),
        // 1000 y 100.
        Regla::pci(INTEL, 0x0083),
        Regla::pci(INTEL, 0x0084),
        Regla::pci(INTEL, 0x08ae),
        Regla::pci(INTEL, 0x08af),
        // 2000, 105 y 135.
        Regla::pci(INTEL, 0x0890),
        Regla::pci(INTEL, 0x0891),
        Regla::pci(INTEL, 0x0887),
        Regla::pci(INTEL, 0x0888),
        Regla::pci(INTEL, 0x0894),
        Regla::pci(INTEL, 0x0895),
        Regla::pci(INTEL, 0x0892),
        Regla::pci(INTEL, 0x0893),
    ],
    firmware: &["iwlwifi-*.ucode"],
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
    let aparato = aparato.pci()?;
    let leer = |en, n| aparato.config_leer(en, n).map_err(|e| Fallo::sistema("leer los identificadores del aparato", e));
    let dispositivo = (leer(0, 4)? >> 16) as u16;
    let modelo = Modelo::de(dispositivo, leer(0x2e, 2)? as u16).ok_or_else(|| Fallo::no_soportado(&format!("el wifi Intel {:04x}", dispositivo)))?;
    let mut t = Transporte::nuevo(aparato, &avisos, AVISO, modelo.mac(), trato(false))?;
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

    let leido = fabrica::leer(&mut t, &modelo).and_then(|d| Fabrica::de(&d, &modelo)).map_err(|f| f.en("leer la memoria de fábrica"))?;
    t.parar()?;
    // La segunda red la tienen que dejar los dos.
    let pan = u.banderas & 1 != 0 && leido.dos_redes;
    t.trato = trato(pan);
    if modelo.wimax {
        diario.anotar("la tarjeta también es de WiMAX: esa parte no se usa");
    }

    let mut c = Chip {
        t,
        m: modelo,
        diario,
        u,
        fab: leido,
        caps: Default::default(),
        pan,
        encendida: false,
        corre: false,
        dormido: false,
        tapada: false,
        enfriar: 0,
        reintento: 0,
        caidas: Vec::new(),
        motivo: String::new(),
        region: Region::default(),
        canales: Vec::new(),
        redes: Default::default(),
        estaciones: Vec::new(),
        busca: None,
        filtro: Filtro::default(),
        antenas_tx: 0,
        antenas_rx: 0,
        alterna: 0,
        rts: None,
        llenas: 0,
        lugares: 0,
        resultados: Vec::new(),
        rastro: Default::default(),
        ajuste: Default::default(),
        calor: Default::default(),
        bt: Default::default(),
        fisica: Vec::new(),
        ampdu: 0,
        ruido: 0,
        cuenta: Contadores::default(),
        aire: Novedades::default(),
    };
    c.elegir_antenas();
    let letrero = c.letrero();
    c.diario.anotar(format!("firmware {}", letrero));

    c.armar_capacidades();
    if c.u.secciones(Clase::Inicio).is_empty() {
        c.diario.avisar("el archivo no trae el firmware de arranque: la radio queda sin calibrar");
    }

    // Un primer arranque, para saber si anda; luego espera apagado.
    c.tapada = !c.t.radio_permitida();
    if c.tapada {
        c.diario.anotar("el interruptor de radio la tiene apagada");
    } else if let Err(f) = c.arrancar() {
        c.recoger_notas();
        for l in c.volcar() {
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
                "{}, antenas de envío {:#x} y de recepción {:#x}, segunda red {}, interrupción {}",
                if c.t.ausente {
                    "ya no está"
                } else if c.dormido {
                    "suspendido"
                } else if c.corre {
                    "encendido"
                } else {
                    "apagado"
                },
                c.antenas_tx,
                c.antenas_rx,
                if c.pan { "sí" } else { "no" },
                c.t.modo_interrupcion()
            ),
            c.salud(),
        ]);
        for r in [BSS, PAN] {
            let red = &c.redes[r];
            let Some(modo) = red.modo() else { continue };
            l.push(format!(
                "interfaz {} ({}){}, última baliza a {} dBm",
                red.id(),
                match modo {
                    Modo::Estacion => "estación",
                    Modo::PuntoAcceso => "punto de acceso",
                    Modo::Monitor => "monitor",
                },
                c.canal_de(r).map_or(String::new(), |x| format!(", canal {} ({:?})", x.numero(), x.ancho)),
                red.senal
            ));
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
        if c.corre {
            notas.push(format!("{}: se apaga; al despertar se vuelve a cargar el firmware", c.m.nombre));
        }
        c.dormido = true;
        if let Err(f) = c.t.irse() {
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
        c.t.aparato().bus_maestro(true).map_err(|e| Fallo::sistema("habilitar el bus al despertar", e))?;
        let _ = c.t.aparato().config_escribir(0x41, 1, 0);
        c.t.comprobar_presencia()?;
        c.dormido = false;
        c.enfriar = 0;
        c.reintento = 0;
        // Deja vigilado el interruptor aunque no se vaya a encender.
        c.t.parar()?;
        c.tapada = !c.t.radio_permitida();
        let mut notas = Vec::new();
        if c.encendida && !c.tapada {
            c.motivo = String::from("la máquina durmió");
            c.arrancar().map_err(|f| f.en("volver a cargar el firmware al despertar"))?;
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
        self.c.fab.mac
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
        if let Err(f) = c.arrancar() {
            c.recoger_notas();
            for l in c.volcar() {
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
                let grados = c.calor.grados.unwrap_or(c.m.corte());
                c.apagar_por_calor(grados);
            } else if causas.error() && c.corre {
                c.levantar(String::from(if causas.error_chip {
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
            let punto = c.redes[PAN].i.is_some();
            if let Some(n) = c.t.atascada(ATASCO).filter(|_| !punto) {
                c.levantar(format!("la cola {} no avanza desde hace 10 s", n));
            } else {
                c.vencer_reservas(ahora);
                c.vigilar_busqueda(ahora);
                c.revisar_estadisticas(ahora);
                c.revisar_calor(ahora);
                for k in 0..c.estaciones.len() {
                    c.decidir_tasa(k);
                }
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
            if let Ok(r) = c.red(interfaz.id) {
                if c.redes[r].i == Some(*interfaz) {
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

    fn ligar_contexto(&mut self, interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        self.con(|c| c.ligar(interfaz, contexto))
    }

    fn proteger(&mut self, interfaz: u8, _enlace: u8, mhz: Option<u16>, ms: u16) -> Result<(), Fallo> {
        self.con(|c| c.reservar(interfaz, mhz, ms))
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.c.region = region.clone();
        if self.c.corre { self.con(|c| c.mandar_potencia(false)) } else { Ok(()) }
    }

    fn fijar_potencia(&mut self, interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.con(|c| {
            let r = c.red(interfaz)?;
            if let Some(d) = &mut c.redes[r].datos {
                d.potencia = dbm;
            }
            c.mandar_potencia(false)
        })
    }

    fn fijar_antenas(&mut self, tx: u8, rx: u8) -> Result<(), Fallo> {
        self.con(|c| {
            if c.redes.iter().any(|r| r.i.is_some()) {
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
            c.arrancar()?;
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

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.con(|c| c.sacar_llave(interfaz, estacion, indice))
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

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.con(|c| c.poner_baliza(interfaz, baliza))
    }

    fn fijar_tim(&mut self, interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.con(|c| c.marcar_tim(interfaz, aid, hay))
    }

    fn cambiar_canal(&mut self, interfaz: u8, _enlace: u8, _canal: &Canal, _cuenta: u8, _callar: bool) -> Result<(), Fallo> {
        // Como punto la cuenta va en la baliza que ya puso el servicio; como estación
        // él mismo la lleva y mueve el contexto al terminar.
        self.con(|c| c.red(interfaz).map(drop))
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.c.filtro = *filtro;
        if !self.c.corre {
            return Ok(());
        }
        self.con(|c| c.comprometer(BSS, false))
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
}
