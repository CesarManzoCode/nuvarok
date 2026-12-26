//! El dominio: todo lo que cuelga de un NHI, y el acceso a la configuración de
//! sus enrutadores. Cada archivo del crate le agrega su parte.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::hilo;
use biblioteca::tiempo::monotonico;
use controlador::Fallo;
use controlador::familias::thunderbolt::InformacionNhi;

use crate::ancho_banda::Grupo;
use crate::control::{Control, Portador, pasados_ms};
use crate::icm::Icm;
use crate::osc::Permitidos;
use crate::registros::Espacio;
use crate::seguridad::{Llavero, Opciones};
use crate::topologia::{Ad, Topologia};
use crate::tuneles::Tunel;
use crate::xdominio::Equipo;

/// Líneas que guarda el diario del dominio.
const MAX_DIARIO: usize = 400;

/// Algo que el servicio tiene que saber.
#[derive(Clone, Debug)]
pub enum Novedad {
    /// Apareció un enrutador.
    Conectado { uuid: [u8; 16], titulo: String },
    Desconectado { uuid: [u8; 16], titulo: String },
    /// Espera a que el usuario decida si puede usar PCIe.
    PideDecision { uuid: [u8; 16], titulo: String },
    /// Se hizo un túnel PCIe: el puente va a aparecer en el bus.
    PcieNuevo { uuid: [u8; 16] },
    /// Hay otro equipo conectado y se sabe quién es.
    EquipoConectado { uuid: [u8; 16], nombre: String },
    EquipoDesconectado { uuid: [u8; 16] },
    /// Se puede hacer red con otro equipo: falta quien la use.
    RedAparece { equipo: u32, mac: [u8; 6], nombre: String },
    /// El enlace de esa red, en Mbit/s; 0 es sin enlace.
    RedEnlace { equipo: u32, mbits: u32 },
    RedDesaparece { equipo: u32 },
    /// Cambió el ancho de un enlace o lo que se repartió.
    Enlace { titulo: String, detalle: String },
    /// Hay una llave nueva que guardar.
    GuardarLlavero,
    /// Algo salió mal, ya con su explicación completa.
    Aviso(String),
}

/// Algo para más tarde.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tarea {
    /// Ver si el monitor de un túnel DP ya negoció.
    Dprx { tunel: u32 },
    /// Devolver el ancho apartado de un grupo.
    SoltarReserva { grupo: u8 },
    /// Repetir un pedido de ancho que llegó antes de tiempo.
    PedidoAncho { ad: Ad, quedan: u8 },
    /// Quedaron avisos sin atender.
    Seguir,
    /// Quitar lo que el firmware no volvió a anunciar al despertar.
    BarrerFirmware,
}

pub struct Dominio {
    pub(crate) control: Control,
    pub(crate) info: InformacionNhi,
    pub(crate) topo: Topologia,
    pub(crate) tuneles: BTreeMap<u32, Tunel>,
    pub(crate) siguiente_tunel: u32,
    pub(crate) grupos: Vec<Grupo>,
    /// Adaptadores DP con lugar para un túnel: entradas y salidas.
    pub(crate) recursos_dp: Vec<Ad>,
    pub(crate) equipos: BTreeMap<u32, Equipo>,
    pub(crate) siguiente_equipo: u32,
    pub(crate) propiedades: crate::xdominio::Propias,
    pub(crate) firmware: Option<Icm>,
    pub(crate) permitidos: Permitidos,
    pub(crate) opciones: Opciones,
    pub(crate) llavero: Llavero,
    pub(crate) novedades: VecDeque<Novedad>,
    pub(crate) tareas: Vec<(i64, Tarea)>,
    pub(crate) andando: bool,
    pub(crate) dormido: bool,
    pub(crate) diario: Vec<String>,
    /// Con qué número se presenta a las tarjetas gráficas.
    pub(crate) numero: u8,
}

impl Dominio {
    /// Un dominio sin arrancar todavía (`arrancar`).
    pub fn nuevo(portador: Box<dyn Portador>, permitidos: Permitidos, opciones: Opciones, llavero: Llavero, nombre: &str) -> Dominio {
        let mut control = Control::nuevo(portador);
        let info = control.nhi().informacion();
        let mut d = Dominio {
            control,
            info,
            topo: Topologia::default(),
            tuneles: BTreeMap::new(),
            siguiente_tunel: 0,
            grupos: alloc::vec![Grupo::default(); crate::ancho_banda::GRUPOS],
            recursos_dp: Vec::new(),
            equipos: BTreeMap::new(),
            siguiente_equipo: 0,
            propiedades: crate::xdominio::Propias::nuevas(nombre),
            firmware: None,
            permitidos,
            opciones,
            llavero,
            novedades: VecDeque::new(),
            tareas: Vec::new(),
            andando: false,
            dormido: false,
            diario: Vec::new(),
            numero: 0,
        };
        d.anotar(format!("{}, túneles permitidos: {}", d.info.chip, d.permitidos));
        d
    }

    /// Le da un número distinto del de los demás dominios. Antes de `arrancar`.
    pub fn numerar(&mut self, numero: u8) {
        self.numero = numero & 0xF;
    }

    pub fn informacion(&self) -> &InformacionNhi {
        &self.info
    }

    pub fn diario(&self) -> &[String] {
        &self.diario
    }

    /// Lo siguiente que el servicio tiene que saber.
    pub fn novedad(&mut self) -> Option<Novedad> {
        self.novedades.pop_front()
    }

    pub(crate) fn anotar(&mut self, linea: impl Into<String>) {
        if self.diario.len() >= MAX_DIARIO {
            // El arranque es lo que explica lo demás: se va una del medio.
            self.diario.remove(MAX_DIARIO / 4);
        }
        self.diario.push(linea.into());
    }

    /// Algo que no anda bien: al diario y al servicio, que lo muestra.
    pub(crate) fn avisar(&mut self, linea: impl Into<String>) {
        let linea = linea.into();
        self.anotar(linea.clone());
        self.novedades.push_back(Novedad::Aviso(linea));
    }

    /// Avisa si `r` falló y sigue. Un aparato que ya no está no es una falla.
    pub(crate) fn seguir(&mut self, que: &str, r: Result<(), Fallo>) {
        if let Err(f) = r {
            if f.causa == controlador::Causa::Ausente {
                self.anotar(format!("{}: {}", que, f));
            } else {
                self.avisar(format!("{}: {}", que, f));
            }
        }
    }

    pub(crate) fn en_ms(&mut self, ms: u64, tarea: Tarea) {
        let cuando = monotonico().saturating_add(i64::try_from(ms).unwrap_or(i64::MAX).saturating_mul(1_000_000));
        self.tareas.retain(|(_, t)| *t != tarea);
        self.tareas.push((cuando, tarea));
    }

    pub(crate) fn quitar_tareas(&mut self, cuales: impl Fn(&Tarea) -> bool) {
        self.tareas.retain(|(_, t)| !cuales(t));
    }

    pub(crate) fn tarea_vencida(&mut self) -> Option<Tarea> {
        let ahora = monotonico();
        let n = self.tareas.iter().position(|(cuando, _)| *cuando <= ahora)?;
        Some(self.tareas.swap_remove(n).1)
    }

    // --- Configuración de un enrutador ---

    fn vigente(&self, e: u32) -> Result<u64, Fallo> {
        let x = self.topo.enr(e)?;
        if x.ido { Err(Fallo::ausente(&x.titulo())) } else { Ok(x.ruta) }
    }

    pub(crate) fn leer_enr(&mut self, e: u32, desde: u32, destino: &mut [u32]) -> Result<(), Fallo> {
        let ruta = self.vigente(e)?;
        self.control.leer(ruta, 0, Espacio::Enrutador, desde, destino)
    }

    pub(crate) fn escribir_enr(&mut self, e: u32, desde: u32, datos: &[u32]) -> Result<(), Fallo> {
        let ruta = self.vigente(e)?;
        self.control.escribir(ruta, 0, Espacio::Enrutador, desde, datos)
    }

    pub(crate) fn enr1(&mut self, e: u32, desde: u32) -> Result<u32, Fallo> {
        let mut v = [0];
        self.leer_enr(e, desde, &mut v)?;
        Ok(v[0])
    }

    pub(crate) fn cambiar_enr(&mut self, e: u32, desde: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.enr1(e, desde)?;
        self.escribir_enr(e, desde, &[v & !quitar | poner])
    }

    pub(crate) fn esperar_enr(&mut self, e: u32, que: &str, desde: u32, mascara: u32, esperado: u32, plazo_ms: u64) -> Result<u32, Fallo> {
        let inicio = monotonico();
        loop {
            let v = self.enr1(e, desde)?;
            if v & mascara == esperado {
                return Ok(v);
            }
            if pasados_ms(inicio) >= plazo_ms {
                return Err(Fallo::plazo(&format!("{} (quedó en {:#010x})", que, v)));
            }
            hilo::dormir_ns(75_000);
        }
    }

    // --- Configuración de un adaptador ---

    pub(crate) fn leer_ad(&mut self, a: Ad, desde: u32, destino: &mut [u32]) -> Result<(), Fallo> {
        let ruta = self.vigente(a.e)?;
        self.control.leer(ruta, a.p, Espacio::Adaptador, desde, destino)
    }

    pub(crate) fn escribir_ad(&mut self, a: Ad, desde: u32, datos: &[u32]) -> Result<(), Fallo> {
        let ruta = self.vigente(a.e)?;
        self.control.escribir(ruta, a.p, Espacio::Adaptador, desde, datos)
    }

    pub(crate) fn ad1(&mut self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        let mut v = [0];
        self.leer_ad(a, desde, &mut v)?;
        Ok(v[0])
    }

    pub(crate) fn cambiar_ad(&mut self, a: Ad, desde: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.ad1(a, desde)?;
        self.escribir_ad(a, desde, &[v & !quitar | poner])
    }

    pub(crate) fn esperar_ad(
        &mut self,
        a: Ad,
        que: &str,
        desde: u32,
        mascara: u32,
        esperado: u32,
        plazo_ms: u64,
        pausa_us: u64,
    ) -> Result<u32, Fallo> {
        let inicio = monotonico();
        loop {
            let v = self.ad1(a, desde)?;
            if v & mascara == esperado {
                return Ok(v);
            }
            if pasados_ms(inicio) >= plazo_ms {
                return Err(Fallo::plazo(&format!("{} en el adaptador {} (quedó en {:#010x})", que, a.p, v)));
            }
            hilo::dormir_ns(pausa_us.saturating_mul(1000));
        }
    }

    pub(crate) fn leer_salto(&mut self, a: Ad, salto: u16) -> Result<[u32; 2], Fallo> {
        let ruta = self.vigente(a.e)?;
        let mut v = [0; 2];
        self.control.leer(ruta, a.p, Espacio::Caminos, 2 * u32::from(salto), &mut v)?;
        Ok(v)
    }

    pub(crate) fn escribir_salto(&mut self, a: Ad, salto: u16, v: [u32; 2]) -> Result<(), Fallo> {
        let ruta = self.vigente(a.e)?;
        self.control.escribir(ruta, a.p, Espacio::Caminos, 2 * u32::from(salto), &v)
    }

    // --- Desde la capacidad de un adaptador ---

    /// Dónde está el registro `desde` de una capacidad que tiene que existir.
    fn en_cap(cap: u32, que: &str, desde: u32) -> Result<u32, Fallo> {
        if cap == 0 { Err(Fallo::no_soportado(que)) } else { Ok(cap + desde) }
    }

    pub(crate) fn de_carril(&self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        Self::en_cap(self.topo.ad(a).cap_carril, "un adaptador sin capacidad de carril", desde)
    }

    pub(crate) fn de_puerto(&self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        Self::en_cap(self.topo.ad(a).cap_usb4, "un puerto sin capacidad USB4", desde)
    }

    pub(crate) fn de_protocolo(&self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        Self::en_cap(self.topo.ad(a).cap_protocolo, "un adaptador sin capacidad de protocolo", desde)
    }

    pub(crate) fn de_tiempo(&self, a: Ad, desde: u32) -> Result<u32, Fallo> {
        Self::en_cap(self.topo.ad(a).cap_tmu, "un adaptador sin unidad de tiempo", desde)
    }
}
