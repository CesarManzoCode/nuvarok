//! La controladora MPI 3.0: registros del sistema, reinicios, colas y órdenes.
//!
//! Hay un par de colas de administración (tramas de 128 bytes) y un par de
//! colas de operación para las órdenes SCSI. Las respuestas son descriptores de
//! 16 bytes con un bit de fase; los que traen trama la dejan en un búfer que se
//! devuelve a la cola de libres, igual que los búferes de sentido.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::eprintln;
use controlador::familias::almacenamiento::{Aviso, ClaseFallo, FalloOrden, Reanudacion, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Tramo, Vectores};
use controlador::{Avisos, Causa, Con, Contexto, Fallo, espera};
use lsi::memoria::{le16, le32, le64, poner, poner16, poner32, poner64};
use lsi::mpi::{self, Final};
use lsi::{Adaptador, Alcance, Clase, Destino, Fin, Gestion, Peticion};

use crate::{SAS4116, firmware};

const INFO_IOC: usize = 0x00;
pub const CONFIGURACION: usize = 0x14;
const ESTADO: usize = 0x1c;
const ENTRADAS_ADMIN: usize = 0x24;
const COLA_ADMIN_PETICIONES: usize = 0x28;
const COLA_ADMIN_RESPUESTAS: usize = 0x30;
const ADMIN_PUESTAS: usize = 0x1000;
const ADMIN_LEIDAS: usize = 0x1004;
/// Índices de la cola de operación 1.
const PETICIONES_PUESTAS: usize = 0x1008;
const RESPUESTAS_LEIDAS: usize = 0x100c;
const SECUENCIA: usize = 0x1c04;
const DIAGNOSTICO: usize = 0x1c08;
const FALLA: usize = 0x1c10;
const LIBRES_RESPUESTA: usize = 0x1c40;
const LIBRES_SENTIDO: usize = 0x1c44;
const BYTES_REGISTROS: usize = 0x2000;

const CONF_ENCENDIDA: u32 = 0x0000_0001;
const CONF_APAGADO: u32 = 0x0000_c000;
const CONF_APAGADO_NORMAL: u32 = 0x0000_4000;
const EST_LISTA: u32 = 0x0000_0001;
const EST_FALLA: u32 = 0x0000_0002;
const EST_APAGADO: u32 = 0x0000_000c;
const EST_APAGADO_HECHO: u32 = 0x0000_0008;
const EST_HUBO_REINICIO: u32 = 0x0000_0010;
const DIAG_PERMITIDO: u32 = 0x0000_0001;
const DIAG_GUARDANDO: u32 = 0x0000_0080;
const DIAG_REINICIO_SUAVE: u32 = 0x0000_0100;
const CLAVES: [u32; 7] = [0x0, 0xf, 0x4, 0xb, 0x2, 0x7, 0xd];

pub const TRAMA_ADMIN: usize = 128;
const ADMIN_PETICIONES: usize = 8192 / TRAMA_ADMIN;
const DESCRIPTOR: usize = 16;
const ADMIN_RESPUESTAS: usize = 32768 / DESCRIPTOR;
const PROFUNDIDAD_PETICIONES: usize = 512;
const MAX_FICHAS: u16 = 128;
/// Búferes de respuesta de más, para sucesos y administración.
const DE_SUCESOS: usize = 64;
const BYTES_SENTIDO: usize = 256;
/// Donde empieza la lista de tramos en una orden SCSI.
const LISTA: usize = 0x40;
const ELEMENTO: usize = 16;
const ELEMENTO_SIMPLE: u8 = 0x00;
const ELEMENTO_ULTIMA_CADENA: u8 = 0x30;
const FIN_DE_LISTA: u8 = 0x08;
/// Cadena de cada ficha.
const BYTES_CADENA: usize = 4096;
const ELEMENTOS_CADENA: usize = BYTES_CADENA / ELEMENTO;
const MAX_BYTES_ORDEN: u64 = 4 << 20;
pub const MAX_BYTES_NVME: u32 = 128 << 10;

const DESCRIPTOR_TRAMA: u16 = 0x0000;
const DESCRIPTOR_BIEN: u16 = 0x1000;
const DESCRIPTOR_ESTADO: u16 = 0x3000;

const FUNCION_SCSI: u8 = 0x20;
const FUNCION_IOC_INIT: u8 = 0x02;
pub const FUNCION_SUCESOS: u8 = 0x04;

/// Etiquetas de la cola de administración.
pub const ETIQUETA_ORDEN: u16 = 1;
pub const ETIQUETA_ACUSE: u16 = 2;
pub const ETIQUETA_SUCESOS: u16 = 3;

/// Lo que dijo de sí el firmware.
#[derive(Clone, Copy, Debug, Default)]
pub struct Datos {
    pub producto: u16,
    pub firmware: [u8; 8],
    pub ordenes: u16,
    pub trama_respuesta: usize,
    pub trama_peticion: usize,
    pub descriptor_operacion: usize,
    /// Bytes por orden; 0 si no lo dice.
    pub bytes_orden: u64,
    pub plazo_apagado: u16,
}

/// Cola de respuestas con su bit de fase.
struct Respuestas {
    memoria: Coherente,
    n: usize,
    paso: usize,
    leida: usize,
    fase: u16,
}

impl Respuestas {
    fn nueva(dma: &Dma, n: usize, paso: usize) -> Result<Respuestas, Fallo> {
        let memoria = dma.coherente(n * paso)?;
        memoria.poner_cero(0, n * paso);
        Ok(Respuestas { memoria, n, paso, leida: 0, fase: 1 })
    }

    /// El descriptor siguiente, si el firmware ya lo escribió.
    fn siguiente(&mut self) -> Option<[u8; DESCRIPTOR]> {
        let d = self.leida * self.paso;
        controlador::pci::dma::recoger();
        if (self.memoria.leer32(d + 12) >> 16) as u16 & 1 != self.fase {
            return None;
        }
        controlador::pci::dma::recoger();
        let mut b = [0u8; DESCRIPTOR];
        self.memoria.copiar_de(d, &mut b);
        self.leida += 1;
        if self.leida == self.n {
            self.leida = 0;
            self.fase ^= 1;
        }
        Some(b)
    }
}

/// Búferes que el firmware toma de una cola de direcciones libres.
struct Libres {
    buferes: Coherente,
    cola: Coherente,
    n: usize,
    bytes: usize,
    siguiente: usize,
}

impl Libres {
    fn nueva(dma: &Dma, n: usize, bytes: usize) -> Result<Libres, Fallo> {
        let buferes = dma.coherente(n * bytes)?;
        // La cola tiene una entrada más que búferes: nunca está llena.
        let cola = dma.coherente((n + 1) * 8)?;
        for i in 0..n {
            cola.escribir(i * 8, buferes.bus_en(i * bytes));
        }
        cola.escribir(n * 8, 0u64);
        Ok(Libres { buferes, cola, n, bytes, siguiente: n })
    }

    /// Copia el búfer de la dirección `bus` y lo devuelve a la cola. `None` si
    /// la dirección no es de un búfer.
    fn tomar(&mut self, bus: u64, regs: &Registros, indice: usize) -> Option<Vec<u8>> {
        let d = usize::try_from(bus.wrapping_sub(self.buferes.bus())).ok()?;
        if d % self.bytes != 0 || d / self.bytes >= self.n {
            return None;
        }
        controlador::pci::dma::recoger();
        let mut b = alloc::vec![0u8; self.bytes];
        self.buferes.copiar_de(d, &mut b);
        self.cola.escribir(self.siguiente * 8, bus);
        self.siguiente = (self.siguiente + 1) % (self.n + 1);
        controlador::pci::dma::publicar();
        regs.escribir32(indice, self.siguiente as u32);
        Some(b)
    }
}

struct Operacion {
    peticiones: Coherente,
    respuestas: Respuestas,
    cadenas: Coherente,
    puesta: usize,
}

struct Colas {
    admin_peticiones: Coherente,
    admin_puesta: usize,
    admin_respuestas: Respuestas,
    libres: Option<(Libres, Libres)>,
    operacion: Option<Operacion>,
}

pub struct Mpi3 {
    aparato: Aparato,
    pub regs: Registros,
    vectores: Vectores,
    control: Dma,
    datos_dma: Dma,
    colas: Option<Colas>,
    /// Página para hechos, datos del equipo y configuración.
    pub pagina: Coherente,
    pub datos: Datos,
    modelo: u64,
    fichas: u16,
    /// Bytes de la orden de cada ficha ocupada.
    largos: Vec<Option<u32>>,
    pendientes: Vec<Fin>,
    esperada: Option<u16>,
    respuesta: Option<Vec<u8>>,
    /// Sucesos que piden acuse.
    pub acuses: Vec<(u8, u32)>,
    pub cambio: bool,
    /// Asas que el firmware dio por idas y todavía no se le devolvieron.
    pub idas: Vec<u16>,
    /// Asas de la última lista de destinos.
    pub listadas: Vec<u16>,
    /// El menor máximo de bytes por orden de los NVMe vistos.
    pub bytes_nvme: u32,
    pub diario: Diario,
    _avisos: Avisos,
    ausente: bool,
    quieta: bool,
}

impl Mpi3 {
    pub fn abrir(contexto: Contexto) -> Result<Mpi3, Fallo> {
        let Contexto { aparato, dato: modelo, avisos, diario, .. } = contexto;
        let aparato = aparato.pci()?;
        Capacidades::de(&aparato).despertar()?;
        let (_, regs) = Registros::primero(&aparato, BYTES_REGISTROS)?;
        // Las colas van por debajo de 4 GiB; los datos no.
        let control = Dma::nuevo(&aparato, 32)?;
        let datos_dma = Dma::nuevo(&aparato, 64)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        let pagina = control.coherente(4096)?;
        let mut s = Mpi3 {
            aparato,
            regs,
            vectores,
            control,
            datos_dma,
            colas: None,
            pagina,
            datos: Datos::default(),
            modelo,
            fichas: 0,
            largos: Vec::new(),
            pendientes: Vec::new(),
            esperada: None,
            respuesta: None,
            acuses: Vec::new(),
            cambio: false,
            idas: Vec::new(),
            listadas: Vec::new(),
            bytes_nvme: MAX_BYTES_NVME,
            diario,
            _avisos: avisos,
            ausente: false,
            quieta: false,
        };
        s.diario.anotar(format!("MPI 3.0, aparato {:#06x}, interrupción {}", modelo, s.vectores.nombre()));
        if let Err(f) = s.iniciar() {
            let _ = s.aparato.bus_maestro(false);
            s.quieta = true;
            return Err(f);
        }
        Ok(s)
    }

    /// Lo que el firmware pide como mucho para pasar de un estado a otro.
    fn plazo_listo_us(&self) -> u64 {
        // El campo viene en unidades de 2 s.
        u64::from((self.regs.leer32(INFO_IOC) >> 24) * 2).clamp(30, 300) * 1_000_000
    }

    fn falla(&self) -> String {
        format!("código de falla {:#06x}", self.regs.leer32(FALLA) & 0xffff)
    }

    fn borrar_historia(&self) {
        let e = self.regs.leer32(ESTADO);
        if e & EST_HUBO_REINICIO != 0 {
            self.regs.escribir32(ESTADO, e);
        }
    }

    fn en_reposo(&self) -> bool {
        let e = self.regs.leer32(ESTADO);
        e & (EST_LISTA | EST_FALLA) == 0 && self.regs.leer32(CONFIGURACION) & CONF_ENCENDIDA == 0
    }

    /// Reinicio de la unidad de mensajes: apaga el IOC sin reiniciar el chip.
    fn reinicio_de_mensajes(&mut self) -> Result<(), Fallo> {
        self.borrar_historia();
        let c = self.regs.leer32(CONFIGURACION);
        self.regs.escribir32(CONFIGURACION, c & !CONF_ENCENDIDA);
        espera::exigir("que la controladora se apague", 120_000_000, || {
            self.regs.leer32(ESTADO) & EST_HUBO_REINICIO != 0 && self.en_reposo()
        })?;
        self.borrar_historia();
        Ok(())
    }

    fn reinicio_suave(&mut self) -> Result<(), Fallo> {
        self.borrar_historia();
        let mut abierto = false;
        for _ in 0..5 {
            for clave in CLAVES {
                self.regs.escribir32(SECUENCIA, clave);
            }
            if espera::hasta(1000, || self.regs.leer32(DIAGNOSTICO) & DIAG_PERMITIDO != 0) {
                abierto = true;
                break;
            }
        }
        if !abierto {
            return Err(Fallo::protocolo("el registro de diagnóstico no se abre"));
        }
        let diag = self.regs.leer32(DIAGNOSTICO);
        self.regs.escribir32(DIAGNOSTICO, diag | DIAG_REINICIO_SUAVE);
        let fin = espera::exigir("que el reinicio suave termine", 30_000_000, || {
            self.regs.leer32(ESTADO) & EST_HUBO_REINICIO != 0 && self.en_reposo()
        });
        // Cierra otra vez el diagnóstico.
        self.regs.escribir32(SECUENCIA, CLAVES[2]);
        self.borrar_historia();
        fin
    }

    /// Deja el IOC apagado, venga como venga.
    fn a_reposo(&mut self) -> Result<(), Fallo> {
        if self.regs.leer32(ESTADO) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("la controladora"));
        }
        // Que termine lo que esté haciendo.
        espera::hasta(self.plazo_listo_us(), || {
            let e = self.regs.leer32(ESTADO);
            let encendida = self.regs.leer32(CONFIGURACION) & CONF_ENCENDIDA != 0;
            e & EST_FALLA != 0 || (e & EST_LISTA != 0) == encendida
        });
        let e = self.regs.leer32(ESTADO);
        if e & EST_FALLA == 0
            && e & EST_LISTA != 0
            && let Err(f) = self.reinicio_de_mensajes()
        {
            self.diario.avisar(format!("{}", f));
        }
        if self.en_reposo() {
            self.borrar_historia();
            return Ok(());
        }
        if self.regs.leer32(ESTADO) & EST_FALLA != 0 {
            let texto = format!("firmware en falla, {}", self.falla());
            self.diario.avisar(texto);
            espera::hasta(60_000_000, || self.regs.leer32(DIAGNOSTICO) & DIAG_GUARDANDO == 0);
        }
        self.reinicio_suave()
    }

    /// Desde cualquier estado: colas, hechos, IOC INIT, sucesos y puerto.
    fn iniciar(&mut self) -> Result<(), Fallo> {
        self.a_reposo()?;
        // La memoria de la vez anterior se suelta antes de pedir otra.
        self.colas = None;
        self.largos.clear();
        self.pendientes.clear();
        self.acuses.clear();
        self.idas.clear();
        self.listadas.clear();
        self.quieta = false;
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;

        let admin_peticiones = self.control.coherente(ADMIN_PETICIONES * TRAMA_ADMIN)?;
        let admin_respuestas = Respuestas::nueva(&self.control, ADMIN_RESPUESTAS, DESCRIPTOR)?;
        self.regs.escribir32(ENTRADAS_ADMIN, (ADMIN_RESPUESTAS as u32) << 16 | ADMIN_PETICIONES as u32);
        self.regs.escribir64_partido(COLA_ADMIN_PETICIONES, admin_peticiones.bus());
        self.regs.escribir64_partido(COLA_ADMIN_RESPUESTAS, admin_respuestas.memoria.bus());
        self.regs.escribir32(ADMIN_PUESTAS, 0);
        self.regs.escribir32(ADMIN_LEIDAS, 0);
        self.colas = Some(Colas { admin_peticiones, admin_puesta: 0, admin_respuestas, libres: None, operacion: None });

        let c = self.regs.leer32(CONFIGURACION);
        self.regs.escribir32(CONFIGURACION, c & !CONF_APAGADO | CONF_ENCENDIDA);
        espera::exigir("que la controladora quede lista", self.plazo_listo_us(), || {
            self.regs.leer32(ESTADO) & (EST_LISTA | EST_FALLA | EST_HUBO_REINICIO) != 0
        })?;
        let e = self.regs.leer32(ESTADO);
        if e & EST_LISTA == 0 || e & (EST_FALLA | EST_HUBO_REINICIO) != 0 {
            return Err(Fallo::protocolo(format!("la controladora no quedó lista: estado {:#010x}, {}", e, self.falla())));
        }

        self.datos = firmware::hechos(self)?;
        let d = self.datos;
        let fichas = d.ordenes.saturating_sub(16).min(MAX_FICHAS);
        if fichas == 0 {
            return Err(Fallo::protocolo(format!("el firmware admite {} órdenes, demasiado pocas", d.ordenes)));
        }
        self.arrancar_ioc(fichas)?;
        firmware::pedir_sucesos(self)?;
        self.crear_colas(fichas)?;
        self.fichas = fichas;
        self.largos = (0..fichas).map(|_| None).collect();
        firmware::encender_puerto(self)
    }

    /// Búferes de respuesta y de sentido, y IOC INIT.
    fn arrancar_ioc(&mut self, fichas: u16) -> Result<(), Fallo> {
        let n = usize::from(fichas) + DE_SUCESOS;
        let n_sentidos = usize::from(fichas) + 8;
        let respuestas = Libres::nueva(&self.control, n, self.datos.trama_respuesta)?;
        let sentidos = Libres::nueva(&self.control, n_sentidos, BYTES_SENTIDO)?;
        // Los datos del equipo, para los registros del firmware.
        let mut equipo = [0u8; 0x78];
        poner32(&mut equipo, 0x00, 0x78);
        poner(&mut equipo, 0x04, b"Nuvarok");
        poner(&mut equipo, 0x10, b"Nuvarok");
        poner(&mut equipo, 0x2c, b"mpi3");
        self.pagina.poner_cero(0, self.pagina.largo());
        self.pagina.copiar_a(0, &equipo);
        let mut p = [0u8; 0x40];
        p[0x03] = FUNCION_IOC_INIT;
        // Acepta respuestas de estado para las órdenes SCSI.
        p[0x07] = 0x04;
        // Versión 3.0, unidad 42.
        poner(&mut p, 0x0c, &[0, 42, 0, 3]);
        poner64(&mut p, 0x10, biblioteca::tiempo::pared().max(0) as u64 / 1_000_000);
        p[0x19] = 0x03; // controlador del equipo
        poner16(&mut p, 0x1c, (n + 1) as u16);
        poner64(&mut p, 0x20, respuestas.cola.bus());
        poner16(&mut p, 0x2c, (n_sentidos + 1) as u16);
        poner16(&mut p, 0x2e, BYTES_SENTIDO as u16);
        poner64(&mut p, 0x30, sentidos.cola.bus());
        poner64(&mut p, 0x38, self.pagina.bus());
        let r = self.administrar(&mut p, firmware::PLAZO_US)?;
        firmware::comprobar("IOC INIT", &r)?;
        if let Some(c) = &mut self.colas {
            c.libres = Some((respuestas, sentidos));
        }
        controlador::pci::dma::publicar();
        self.regs.escribir32(LIBRES_RESPUESTA, n as u32);
        self.regs.escribir32(LIBRES_SENTIDO, n_sentidos as u32);
        Ok(())
    }

    fn crear_colas(&mut self, fichas: u16) -> Result<(), Fallo> {
        let d = self.datos;
        let n = if self.modelo == SAS4116 { 4096 } else { 2048 };
        let respuestas = Respuestas::nueva(&self.control, n, d.descriptor_operacion)?;
        let peticiones = self.control.coherente(PROFUNDIDAD_PETICIONES * d.trama_peticion)?;
        let cadenas = self.control.coherente(usize::from(fichas) * BYTES_CADENA)?;
        firmware::crear_colas(self, respuestas.memoria.bus(), n as u16, peticiones.bus(), PROFUNDIDAD_PETICIONES as u16)?;
        if let Some(c) = &mut self.colas {
            c.operacion = Some(Operacion { peticiones, respuestas, cadenas, puesta: 0 });
        }
        Ok(())
    }

    /// Pone una trama en la cola de administración con su etiqueta ya escrita.
    pub fn entregar_admin(&mut self, pedido: &[u8]) -> Result<(), Fallo> {
        let Some(c) = &mut self.colas else { return Err(Fallo::protocolo("la controladora no tiene colas")) };
        if pedido.len() > TRAMA_ADMIN {
            return Err(Fallo::nuevo(Causa::Argumento, "una orden que no cabe en la trama"));
        }
        let d = c.admin_puesta * TRAMA_ADMIN;
        c.admin_peticiones.poner_cero(d, TRAMA_ADMIN);
        c.admin_peticiones.copiar_a(d, pedido);
        // Las órdenes se esperan de una en una: la cola no se llena.
        c.admin_puesta = (c.admin_puesta + 1) % ADMIN_PETICIONES;
        controlador::pci::dma::publicar();
        self.regs.escribir32(ADMIN_PUESTAS, c.admin_puesta as u32);
        Ok(())
    }

    /// Manda una orden de administración y espera su respuesta, que trae el
    /// IOCStatus en 0x0a aunque el firmware conteste sin trama.
    pub fn administrar(&mut self, pedido: &mut [u8], plazo_us: u64) -> Result<Vec<u8>, Fallo> {
        self.administrar_con(pedido, ETIQUETA_ORDEN, plazo_us)
    }

    pub fn administrar_con(&mut self, pedido: &mut [u8], etiqueta: u16, plazo_us: u64) -> Result<Vec<u8>, Fallo> {
        poner16(pedido, 0x00, etiqueta);
        self.esperada = Some(etiqueta);
        self.respuesta = None;
        self.entregar_admin(pedido)?;
        let llego = espera::hasta(plazo_us, || {
            self.vaciar_admin();
            self.respuesta.is_some()
        });
        self.esperada = None;
        match self.respuesta.take() {
            Some(r) if llego => Ok(r),
            _ => {
                let funcion = pedido.get(3).copied().unwrap_or(0);
                Err(Fallo::plazo(&format!("la orden de función {:#04x}", funcion)))
            }
        }
    }

    pub fn vaciar_admin(&mut self) {
        let mut procesadas = 0;
        while procesadas < ADMIN_RESPUESTAS {
            let Some(c) = &mut self.colas else { return };
            let Some(d) = c.admin_respuestas.siguiente() else { break };
            procesadas += 1;
            let (etiqueta, trama) = match le16(&d, 0x0e) & 0xf000 {
                DESCRIPTOR_TRAMA => {
                    let bus = le64(&d, 0x00);
                    let tomada = c.libres.as_mut().and_then(|(r, _)| r.tomar(bus, &self.regs, LIBRES_RESPUESTA));
                    let Some(t) = tomada else {
                        self.diario.avisar(format!("la cola trajo la trama {:#x}, que no es nuestra", bus));
                        continue;
                    };
                    (le16(&t, 0x00), t)
                }
                tipo @ (DESCRIPTOR_ESTADO | DESCRIPTOR_BIEN) => {
                    let mut t = alloc::vec![0u8; 0x20];
                    if tipo == DESCRIPTOR_ESTADO {
                        poner16(&mut t, 0x0a, le16(&d, 0x00));
                        poner32(&mut t, 0x0c, le32(&d, 0x04));
                    }
                    (le16(&d, 0x0c), t)
                }
                _ => continue,
            };
            if trama.get(3) == Some(&FUNCION_SUCESOS) {
                firmware::suceso(self, &trama);
            }
            if self.esperada == Some(etiqueta) {
                self.respuesta = Some(trama);
            }
        }
        if procesadas > 0
            && let Some(c) = &self.colas
        {
            self.regs.escribir32(ADMIN_LEIDAS, c.admin_respuestas.leida as u32);
        }
        while let Some((suceso, contexto)) = self.acuses.pop() {
            if let Err(f) = self.entregar_admin(&firmware::acuse(suceso, contexto)) {
                self.diario.avisar(format!("{}", f));
            }
        }
    }

    fn vaciar_operacion(&mut self) {
        let mut procesadas = 0;
        loop {
            let Some(c) = &mut self.colas else { return };
            let Some(op) = &mut c.operacion else { return };
            if procesadas >= op.respuestas.n {
                break;
            }
            let Some(d) = op.respuestas.siguiente() else { break };
            procesadas += 1;
            match le16(&d, 0x0e) & 0xf000 {
                DESCRIPTOR_BIEN => {
                    if let Some((ficha, _)) = ficha_de(&mut self.largos, le16(&d, 0x0c)) {
                        let resultado = Ok(lsi::Resultado { estado: 0, sentido: Vec::new(), resto: 0 });
                        self.pendientes.push(Fin { ficha, resultado });
                    }
                }
                DESCRIPTOR_ESTADO => {
                    if let Some((ficha, largo)) = ficha_de(&mut self.largos, le16(&d, 0x0c)) {
                        let f = Final { ioc: le16(&d, 0x00), registro: le32(&d, 0x04), estado: 0, situacion: 0, transferidos: 0, sentido: &[] };
                        self.pendientes.push(Fin { ficha, resultado: mpi::resultado(largo, &f) });
                    }
                }
                DESCRIPTOR_TRAMA => {
                    let bus = le64(&d, 0x00);
                    let Some((respuestas, sentidos)) = &mut c.libres else { continue };
                    let Some(t) = respuestas.tomar(bus, &self.regs, LIBRES_RESPUESTA) else {
                        self.diario.avisar(format!("la cola trajo la trama {:#x}, que no es nuestra", bus));
                        continue;
                    };
                    // El búfer de sentido se devuelve aunque la orden ya no exista.
                    let bus_sentido = le64(&t, 0x30);
                    let sentido = if bus_sentido == 0 { None } else { sentidos.tomar(bus_sentido, &self.regs, LIBRES_SENTIDO) };
                    if t.get(3) != Some(&FUNCION_SCSI) {
                        continue;
                    }
                    let Some((ficha, largo)) = ficha_de(&mut self.largos, le16(&t, 0x00)) else { continue };
                    let situacion = t.get(0x11).copied().unwrap_or(0);
                    let sentido = sentido.unwrap_or_default();
                    let n = (le32(&t, 0x18) as usize).min(sentido.len());
                    // En MPI3 el sentido vale cuando su campo es 0.
                    let valido = u8::from(situacion & 0x03 == 0 && n > 0);
                    let f = Final {
                        ioc: le16(&t, 0x0a),
                        registro: le32(&t, 0x0c),
                        estado: t.get(0x10).copied().unwrap_or(0),
                        situacion: situacion & 0x0c | valido,
                        transferidos: le32(&t, 0x14),
                        sentido: &sentido[..n],
                    };
                    self.pendientes.push(Fin { ficha, resultado: mpi::resultado(largo, &f) });
                }
                _ => {}
            }
        }
        if procesadas > 0
            && let Some(op) = self.colas.as_ref().and_then(|c| c.operacion.as_ref())
        {
            self.regs.escribir32(RESPUESTAS_LEIDAS, op.respuestas.leida as u32);
        }
    }

    /// Apaga el IOC avisándole, para que guarde sus cachés.
    fn aquietar(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        if self.quieta {
            return hecho;
        }
        let e = self.regs.leer32(ESTADO);
        if e != u32::MAX && e & (EST_LISTA | EST_FALLA) == EST_LISTA {
            let c = self.regs.leer32(CONFIGURACION);
            self.regs.escribir32(CONFIGURACION, c & !CONF_APAGADO | CONF_APAGADO_NORMAL);
            let plazo = u64::from(self.datos.plazo_apagado.clamp(30, 600)) * 1_000_000;
            if espera::hasta(plazo, || self.regs.leer32(ESTADO) & EST_APAGADO == EST_APAGADO_HECHO) {
                hecho.push(String::from("controladora apagada en orden"));
            } else {
                hecho.push(String::from("la controladora no terminó de apagarse"));
            }
        }
        if let Err(f) = self.a_reposo() {
            let texto = format!("no se pudo detener la controladora: {}", f);
            eprintln!("mpi3: {}", texto);
            hecho.push(texto);
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            hecho.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        self.largos.iter_mut().for_each(|l| *l = None);
        self.quieta = true;
        hecho
    }

    fn principal(&self) -> usize {
        self.datos.trama_peticion.saturating_sub(LISTA) / ELEMENTO
    }
}

/// La ficha de una etiqueta de orden SCSI, si está ocupada.
fn ficha_de(largos: &mut [Option<u32>], etiqueta: u16) -> Option<(u16, u32)> {
    let ficha = etiqueta.checked_sub(1)?;
    let largo = largos.get_mut(usize::from(ficha))?.take()?;
    Some((ficha, largo))
}

fn elemento(b: &mut [u8], n: usize, bus: u64, largo: u32, banderas: u8) {
    let d = n * ELEMENTO;
    poner64(b, d, bus);
    poner32(b, d + 8, largo);
    poner32(b, d + 12, u32::from(banderas) << 24);
}

/// La lista de `tramos`: en la trama mientras quepan y, si no, el último hueco
/// lleva a la cadena.
fn lista(trama: &mut [u8], cadena: &mut [u8], cadena_bus: u64, principal: usize, tramos: &[Tramo]) {
    if tramos.is_empty() {
        elemento(trama, 0, u64::MAX, 0, ELEMENTO_SIMPLE | FIN_DE_LISTA);
        return;
    }
    let directos = if tramos.len() <= principal { tramos.len() } else { principal - 1 };
    for (i, t) in tramos.iter().enumerate() {
        let fin = if i + 1 == tramos.len() { FIN_DE_LISTA } else { 0 };
        let (destino, n) = if i < directos { (&mut *trama, i) } else { (&mut *cadena, i - directos) };
        elemento(destino, n, t.bus, t.largo as u32, ELEMENTO_SIMPLE | fin);
    }
    if directos < tramos.len() {
        let bytes = ((tramos.len() - directos) * ELEMENTO) as u32;
        elemento(trama, directos, cadena_bus, bytes, ELEMENTO_ULTIMA_CADENA);
    }
}

impl Drop for Mpi3 {
    fn drop(&mut self) {
        // El firmware deja de escribir antes de que la memoria se suelte.
        if !self.ausente {
            self.aquietar();
        } else {
            let _ = self.aparato.bus_maestro(false);
        }
    }
}

impl Adaptador for Mpi3 {
    fn dma(&self) -> Dma {
        self.datos_dma.clone()
    }

    fn fichas(&self) -> u16 {
        self.fichas
    }

    fn alcance(&self, clase: Clase) -> Alcance {
        let tramos = (self.principal().saturating_sub(1) + ELEMENTOS_CADENA) as u32;
        let firmware = if self.datos.bytes_orden == 0 { 1 << 20 } else { self.datos.bytes_orden };
        let mut bytes = firmware.min(MAX_BYTES_ORDEN).min(u64::from(tramos - 1) * 4096) as u32;
        if clase == Clase::Nvme {
            bytes = bytes.min(self.bytes_nvme);
        }
        Alcance { bytes, tramos, bytes_tramo: mpi::MPI_BYTES_ELEMENTO, por_unidad: 32 }
    }

    fn aviso(&self) -> Aviso {
        Aviso::from(self.vectores.modo())
    }

    fn enviar(&mut self, ficha: u16, p: &Peticion) -> Result<(), FalloOrden> {
        if p.cdb.len() > 32 {
            return Err(FalloOrden::no_soportado("un CDB de más de 32 bytes"));
        }
        let n = usize::from(ficha);
        if n >= self.largos.len() || self.largos[n].is_some() {
            return Err(FalloOrden::nuevo(ClaseFallo::Aparato, format!("la ficha {} no está libre", ficha)));
        }
        let principal = self.principal();
        let tramos = lsi::memoria::partir(p.tramos, mpi::MPI_BYTES_ELEMENTO as usize, principal - 1 + ELEMENTOS_CADENA)?;
        let bytes_trama = self.datos.trama_peticion;
        let Some(op) = self.colas.as_mut().and_then(|c| c.operacion.as_mut()) else {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, String::from("la controladora no tiene colas")));
        };
        // La entrada puede medir más que lo que se usa: ahí caben más tramos.
        let mut t = alloc::vec![0u8; bytes_trama];
        poner16(&mut t, 0x00, ficha + 1);
        t[0x03] = FUNCION_SCSI;
        poner16(&mut t, 0x0a, p.asa as u16);
        let direccion = match p.sentido {
            Sentido::Ninguno => 0,
            Sentido::DelAparato => 0x0008_0000,
            Sentido::AlAparato => 0x0004_0000,
        };
        let largo_cdb = if p.cdb.len() > 16 { 0x2000_0000 } else { 0 };
        poner32(&mut t, 0x0c, direccion | largo_cdb);
        poner32(&mut t, 0x14, p.largo);
        poner(&mut t, 0x18, &p.lun.to_be_bytes());
        poner(&mut t, 0x20, p.cdb);
        let desde = n * BYTES_CADENA;
        let mut cadena = [0u8; BYTES_CADENA];
        lista(&mut t[LISTA..], &mut cadena, op.cadenas.bus_en(desde), principal, &tramos);
        op.cadenas.copiar_a(desde, &cadena);
        // Con 128 fichas y 512 entradas la cola no se llena.
        let d = op.puesta * bytes_trama;
        op.peticiones.copiar_a(d, &t);
        op.puesta = (op.puesta + 1) % PROFUNDIDAD_PETICIONES;
        self.largos[n] = Some(p.largo);
        controlador::pci::dma::publicar();
        self.regs.escribir32(PETICIONES_PUESTAS, op.puesta as u32);
        Ok(())
    }

    fn recoger(&mut self, fines: &mut Vec<Fin>) {
        if !self.quieta {
            self.vaciar_admin();
            self.vaciar_operacion();
            // Sin vector pendiente no hace nada.
            let _ = self.vectores.confirmar(0);
        }
        fines.append(&mut self.pendientes);
    }

    fn gestionar(&mut self, gestion: Gestion) -> Result<(), Fallo> {
        firmware::tarea(self, gestion)
    }

    fn destinos(&mut self) -> Result<Vec<Destino>, Fallo> {
        firmware::destinos(self)
    }

    fn olvidar(&mut self, asa: u32) {
        let asa = asa as u16;
        if let Some(i) = self.idas.iter().position(|&a| a == asa) {
            self.idas.swap_remove(i);
            firmware::quitar(self, asa);
        }
    }

    fn cambiaron(&mut self) -> bool {
        core::mem::take(&mut self.cambio)
    }

    fn sano(&mut self) -> Result<(), Fallo> {
        let e = self.regs.leer32(ESTADO);
        if e == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("la controladora"));
        }
        if e & (EST_LISTA | EST_FALLA | EST_HUBO_REINICIO) == EST_LISTA {
            return Ok(());
        }
        Err(Fallo::protocolo(format!("el firmware dejó de operar: estado {:#010x}, {}", e, self.falla())))
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        let fin = self.iniciar();
        if fin.is_err() {
            let _ = self.aparato.bus_maestro(false);
            self.quieta = true;
        }
        fin
    }

    fn detener(&mut self) -> Vec<String> {
        self.aquietar()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Capacidades::de(&self.aparato).despertar()?;
        self.reiniciar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("controladora iniciada de nuevo")] })
    }

    fn describir(&self) -> String {
        let d = &self.datos;
        let f = d.firmware;
        format!(
            "SAS 4 (MPI 3.0): producto {:#06x}, firmware {}.{}.{}.{}-{}, {} órdenes, {}",
            d.producto,
            f[7],
            f[6],
            f[5],
            f[4],
            u16::from_le_bytes([f[0], f[1]]),
            self.fichas,
            self.vectores.nombre(),
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn anotar(&mut self, linea: String) {
        self.diario.anotar(linea);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }
}
