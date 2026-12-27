//! El controlador: arranque de la comunicación, colas de FIB, órdenes,
//! sucesos y reinicio.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, Sentido};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, Registros, Tramo, Vectores, dma};
use controlador::{Avisos, Con, Fallo};
use hba::util::{lectura_escritura, le32, pon32};
use hba::{Adaptador, Final, Hallado, Hecho, Pedido};
use scsi::Resultado;

use crate::chip::{self, Chip, Unidad, buzon, rx, src};
use crate::fib::{self, cab};
use crate::topologia::{self, Fisico, Volumen};

/// Órdenes de datos a la vez.
const MAXIMO_RANURAS: u32 = 128;
const BYTES_PROPIO: usize = 16 * 1024;
const PLAZO_PROPIO_US: u64 = 60_000_000;

/// Disposición del área de comunicación.
const COM_AVISOS: usize = 0;
const COM_RESPUESTAS: usize = 4096;
const COM_INICIO: usize = 8192;
const COM_CABEZAS: usize = 12288;
const COM_ENTRADAS: usize = COM_CABEZAS + 64;
const COM_TEXTO: usize = 24576;
const BYTES_COM: usize = 28 * 1024;

/// Entradas de cada cola de la interfaz de productor y consumidor.
const COLAS: [u32; 8] = [8, 4, 512, 4, 512, 4, 8, 4];
const COLA_AVISOS: usize = 0;
const COLA_ORDENES: usize = 2;
const COLA_RESPUESTAS: usize = 4;
const COLA_CONTESTAR: usize = 6;

/// Opciones del firmware (buzón `PROPIEDADES`).
const COMUNICACION_NUEVA: u32 = 1 << 17;
const AMPLIADAS: u32 = 1 << 23;
const TIPO_1: u32 = 1 << 28;
const TIPO_2: u32 = 1 << 29;
const TIPO_3: u32 = 1 << 30;
const TIPO_4: u32 = 1 << 31;
const FIRMWARE_SA: u32 = 1 << 1;
const REINICIO_SUAVE: u32 = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Interfaz {
    Productor,
    Mensaje,
    Tipo1,
    Tipo2,
    Tipo3,
}

impl Interfaz {
    fn nombre(self) -> &'static str {
        match self {
            Interfaz::Productor => "productor y consumidor",
            Interfaz::Mensaje => "mensajes",
            Interfaz::Tipo1 => "mensajes de tipo 1",
            Interfaz::Tipo2 => "mensajes de tipo 2",
            Interfaz::Tipo3 => "mensajes de tipo 3",
        }
    }
}

/// Lo que la tarjeta limita por sí misma.
#[derive(Clone, Copy)]
pub struct Tarjeta {
    unidad: Unidad,
    /// Las viejas no direccionan por encima de 2 GiB.
    bits: u32,
    tramos_maximos: Option<u32>,
}

impl Tarjeta {
    pub fn de(vendedor: u16, aparato: u16, sub_vendedor: u16, sub: u16) -> Tarjeta {
        let unidad = match aparato {
            0x028b if vendedor == 0x9005 => Unidad::Src,
            0x028c | 0x028d if vendedor == 0x9005 => Unidad::Srcv,
            0x0286 if vendedor == 0x9005 => Unidad::Rkt,
            _ => Unidad::Rx,
        };
        let pocos = matches!(
            (sub_vendedor, sub),
            (0x9005, 0x0290) | (0x1028, 0x0291) | (0x9005, 0x0292) | (0x9005, 0x0293)
        ) && aparato == 0x0285;
        let cortos = vendedor == 0x1028
            || matches!(aparato, 0x0283 | 0x0284)
            || (aparato == 0x0285 && matches!((sub_vendedor, sub), (0x9005, 0x0285..=0x0287) | (0x17aa, 0x0286..=0x0287)));
        Tarjeta {
            unidad,
            bits: if cortos { 31 } else { 32 },
            tramos_maximos: if pocos { Some(17) } else { cortos.then_some(34) },
        }
    }
}

/// Qué se mandó por una ranura.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Clase {
    Bloques,
    Vaciado,
    Srb,
    Nativa,
}

#[derive(Clone, Copy)]
struct Ranura {
    clase: Clase,
    largo: u32,
}

pub struct Aacraid {
    pub(crate) aparato: Aparato,
    pub(crate) chip: Chip,
    tarjeta: Tarjeta,
    vectores: Vectores,
    dma: Dma,
    fibs: Coherente,
    com: Coherente,
    pub(crate) propio: Coherente,
    pub(crate) interfaz: Interfaz,
    /// Firmware «SmartRAID»: modo HBA y direcciones de 64 bits en los SRB.
    pub(crate) sa: bool,
    suave: bool,
    paso: usize,
    pub(crate) fib_maximo: usize,
    pub(crate) sectores_maximos: u32,
    pub(crate) tramos_firmware: u32,
    /// Órdenes de datos; detrás van la FIB propia y la de sucesos.
    datos: usize,
    /// Lugar de lectura en la cola de respuestas de la serie 6 en adelante.
    posicion: usize,
    ranuras: Vec<Option<Ranura>>,
    sueltas: Vec<Hecho>,
    /// La FIB propia tiene respuesta: `Some(rápida)`.
    contestada: Option<bool>,
    /// Una FIB propia vencida sigue dentro del firmware.
    propia_perdida: bool,
    aviso_dentro: bool,
    cambiaron: bool,
    ausente: bool,
    apagado: bool,
    pub(crate) texto: String,
    pub(crate) volumenes: BTreeMap<u32, Volumen>,
    pub(crate) fisicos: BTreeMap<u64, Fisico>,
    pub(crate) canales: u32,
    pub(crate) objetivos: u32,
    pub(crate) jbod: bool,
    pub(crate) bloque_variable: bool,
    pub(crate) virtual_canal: u32,
    pub(crate) virtual_objetivo: u32,
}

impl Aacraid {
    pub fn iniciar(aparato: Aparato, avisos: Avisos, tarjeta: Tarjeta, diario: &mut Diario) -> Result<Aacraid, Fallo> {
        let reg = Registros::bar(&aparato, 0, tarjeta.unidad.largo_registros())?;
        let dma = Dma::nuevo(&aparato, tarjeta.bits)?;
        let paso = 4096 + 64;
        let fibs = dma.coherente((MAXIMO_RANURAS as usize + 2) * paso)?;
        let com = dma.coherente(BYTES_COM)?;
        let propio = dma.coherente(BYTES_PROPIO)?;
        let vectores = Vectores::pedir(&aparato, &avisos, 0, 1, 1)?;
        aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        let mut a = Aacraid {
            aparato,
            chip: Chip { unidad: tarjeta.unidad, reg, msix: false },
            tarjeta,
            vectores,
            dma,
            fibs,
            com,
            propio,
            interfaz: Interfaz::Productor,
            sa: false,
            suave: false,
            paso,
            fib_maximo: 512,
            sectores_maximos: 256,
            tramos_firmware: 32,
            datos: 0,
            posicion: 0,
            ranuras: Vec::new(),
            sueltas: Vec::new(),
            contestada: None,
            propia_perdida: false,
            aviso_dentro: false,
            cambiaron: false,
            ausente: false,
            apagado: false,
            texto: String::new(),
            volumenes: BTreeMap::new(),
            fisicos: BTreeMap::new(),
            canales: 0,
            objetivos: 0,
            jbod: false,
            bloque_variable: false,
            virtual_canal: 0xffff,
            virtual_objetivo: 0,
        };
        a.arrancar()?;
        diario.anotar(a.describir());
        Ok(a)
    }

    /// Lleva el firmware desde donde esté hasta atender órdenes.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.chip.tapar();
        if self.chip.unidad.es_src() {
            if self.chip.estado() & 1 << 16 != 0 {
                self.chip.fuera_msix();
            }
        } else if self.chip.reg.leer8(rx::MASCARA) & 0x0c != 0x0c {
            // Alguien lo dejó en uso (un arranque en caliente).
            self.chip.reiniciar(false)?;
        }
        if self.chip.estado() & chip::PANICO != 0 {
            self.chip.reiniciar(true)?;
        }
        self.chip.esperar_firmware(180)?;
        let plazo = if self.chip.unidad.es_src() { 300_000_000 } else { 30_000_000 };

        let p = self.chip.orden(buzon::PROPIEDADES, [0; 4], plazo)?;
        if p[0] != 1 {
            return Err(Fallo::protocolo(format!("el firmware contestó {:#x} a las propiedades", p[0])));
        }
        let opciones = p[1];
        self.sa = opciones & AMPLIADAS != 0 && p[4] & FIRMWARE_SA != 0;
        self.suave = p[4] & REINICIO_SUAVE != 0;
        self.interfaz = match self.chip.unidad {
            Unidad::Rx | Unidad::Rkt if opciones & COMUNICACION_NUEVA != 0 => Interfaz::Mensaje,
            Unidad::Rx | Unidad::Rkt => Interfaz::Productor,
            Unidad::Src if opciones & TIPO_1 != 0 => Interfaz::Tipo1,
            Unidad::Srcv if opciones & TIPO_2 != 0 => Interfaz::Tipo2,
            Unidad::Srcv if opciones & TIPO_3 != 0 => Interfaz::Tipo3,
            _ => {
                let t = if opciones & TIPO_4 != 0 { " (solo ofrece la síncrona de tipo 4)" } else { "" };
                return Err(Fallo::no_soportado(&format!("la comunicación de un firmware con opciones {:#010x}{}", opciones, t)));
            }
        };

        let r = self.chip.orden(buzon::PREFERENCIAS, [0; 4], plazo)?;
        let mut cola = 512u32;
        (self.fib_maximo, self.sectores_maximos, self.tramos_firmware) = (512, 256, 32);
        if r[0] == 1 {
            self.sectores_maximos = ((r[1] >> 16) << 1).max(16);
            self.fib_maximo = ((r[1] & 0xffe0) as usize).clamp(512, 4096);
            self.tramos_firmware = (r[2] & 0xffff).max(1);
            cola = if self.chip.unidad.es_src() { r[3] >> 16 } else { r[3] & 0xffff };
        }
        if let Some(t) = self.tarjeta.tramos_maximos {
            self.tramos_firmware = self.tramos_firmware.min(t);
        }
        self.datos = cola.saturating_sub(8).clamp(2, MAXIMO_RANURAS) as usize;
        self.ranuras.clear();
        self.ranuras.resize(self.datos, None);
        self.sueltas.clear();
        self.contestada = None;
        self.propia_perdida = false;
        self.aviso_dentro = false;
        self.posicion = 0;

        self.preparar_comunicacion()?;

        let msix = self.vectores.modo() == ModoInterrupcion::MsiX;
        if self.chip.unidad == Unidad::Srcv && msix {
            self.chip.entrar_msix();
        }
        self.chip.destapar(self.interfaz == Interfaz::Productor);

        let inicio = self.com.bus_en(COM_INICIO);
        let p = match self.interfaz {
            Interfaz::Tipo3 => [inicio as u32, (inicio >> 32) as u32, 32 + 64 * 16, 0],
            _ => [inicio as u32, 0, 0, 0],
        };
        dma::publicar();
        self.chip.orden(buzon::INICIAR, p, plazo).map_err(|f| f.en("entregar las colas al firmware"))?;
        self.chip.destapar(self.interfaz == Interfaz::Productor);
        topologia::datos_del_adaptador(self)
    }

    fn preparar_comunicacion(&mut self) -> Result<(), Fallo> {
        self.com.poner_cero(0, BYTES_COM);
        self.fibs.poner_cero(0, self.fibs.largo());
        let total = self.datos + 2;
        let com = |d: usize| self.com.bus_en(d);
        let mut b = [0u8; 80];
        if self.interfaz == Interfaz::Tipo3 {
            pon32(&mut b, 0, 8);
            pon32(&mut b, 4, 1);
            // Comunicación nueva, ahorro y modo HBA.
            pon32(&mut b, 12, 0x1 | 0x20 | 0x400);
            pon32(&mut b, 16, self.sectores_maximos.saturating_mul(512));
            let rrq = com(COM_RESPUESTAS);
            pon32(&mut b, 32, rrq as u32);
            pon32(&mut b, 36, (rrq >> 32) as u32);
            pon32(&mut b, 40, (total as u32) << 16);
        } else {
            let (revision, banderas) = match self.interfaz {
                Interfaz::Productor => (3, 0x20),
                Interfaz::Mensaje => (3, 0x21),
                Interfaz::Tipo1 => (6, 0x20 | 0x1 | 0x40 | 0x80),
                _ => (7, 0x20 | 0x1 | 0x100 | 0x80),
            };
            let revision = if revision == 3 && self.fib_maximo != 512 { 4 } else { revision };
            pon32(&mut b, 0, revision);
            pon32(&mut b, 4, 1);
            pon32(&mut b, 12, com(COM_CABEZAS) as u32);
            pon32(&mut b, 20, com(COM_AVISOS) as u32);
            pon32(&mut b, 28, self.fib_maximo as u32);
            pon32(&mut b, 32, 512);
            pon32(&mut b, 36, com(COM_TEXTO) as u32);
            pon32(&mut b, 40, 256);
            pon32(&mut b, 44, 0xfffff);
            pon32(&mut b, 52, banderas);
            pon32(&mut b, 56, total as u32);
            pon32(&mut b, 60, self.sectores_maximos.saturating_mul(512));
            pon32(&mut b, 64, self.fib_maximo as u32);
            pon32(&mut b, 68, 16);
            if matches!(self.interfaz, Interfaz::Tipo1 | Interfaz::Tipo2) {
                let rrq = com(COM_RESPUESTAS);
                pon32(&mut b, 72, rrq as u32);
                pon32(&mut b, 76, (rrq >> 32) as u32);
            }
        }
        self.com.copiar_a(COM_INICIO, &b);
        for (n, &entradas) in COLAS.iter().enumerate() {
            self.com.escribir::<u32>(COM_CABEZAS + n * 8, entradas);
            self.com.escribir::<u32>(COM_CABEZAS + n * 8 + 4, entradas);
        }
        dma::publicar();
        Ok(())
    }

    // --- FIB ---------------------------------------------------------------------------

    fn lugar(&self, n: usize) -> usize {
        n * self.paso + 32
    }

    fn fib_propia(&self) -> usize {
        self.datos
    }

    fn fib_avisos(&self) -> usize {
        self.datos + 1
    }

    /// Entrega una FIB con cabecera. `rapida`: admite que el firmware conteste
    /// «todo bien» sin escribir la respuesta.
    fn entregar(&mut self, n: usize, orden: u16, datos: &[u8], rapida: bool) -> Result<(), FalloOrden> {
        let largo = fib::CABECERA + datos.len();
        if largo > self.fib_maximo {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("una FIB de {} bytes y el firmware admite {}", largo, self.fib_maximo)));
        }
        let d = self.lugar(n);
        let bus = self.fibs.bus_en(d);
        let tipo2 = matches!(self.interfaz, Interfaz::Tipo2 | Interfaz::Tipo3);
        let mut estado = fib::DEL_ANFITRION
            | fib::INICIADO
            | fib::VACIO
            | fib::ENVIADO_ANFITRION
            | fib::ESPERA_RESPUESTA
            | fib::PRIORIDAD_NORMAL
            | fib::ASINCRONA;
        if rapida {
            estado |= fib::RESPUESTA_RAPIDA;
        }
        self.fibs.poner_cero(d, fib::CABECERA);
        self.fibs.escribir::<u32>(d + cab::ESTADO, estado);
        self.fibs.escribir::<u16>(d + cab::ORDEN, orden);
        self.fibs.escribir::<u8>(d + cab::TIPO, if tipo2 { fib::MAGIA_2 } else { fib::MAGIA });
        self.fibs.escribir::<u16>(d + cab::LARGO, largo as u16);
        self.fibs.escribir::<u16>(d + cab::LARGO_EMISOR, self.fib_maximo as u16);
        self.fibs.escribir::<u32>(d + cab::DIRECCION_EMISOR, if tipo2 { bus as u32 } else { (n as u32) << 2 });
        self.fibs.escribir::<u32>(d + cab::DIRECCION_RECEPTOR, if tipo2 { 0 } else { bus as u32 });
        self.fibs.escribir::<u32>(d + cab::ASA, ((n as u32) << 2) + 1);
        self.fibs.copiar_a(d + fib::CABECERA, datos);
        match self.interfaz {
            Interfaz::Productor => {
                dma::publicar();
                if !self.encolar(COLA_ORDENES, largo as u32, bus as u32) {
                    return Err(FalloOrden::nuevo(ClaseFallo::NoLista, "la cola de órdenes del firmware está llena"));
                }
                self.chip.reg.escribir32(rx::TIMBRE_ENTRADA, 1 << 1);
            }
            Interfaz::Mensaje => {
                dma::publicar();
                let reg = &self.chip.reg;
                let mut indice = u32::MAX;
                espera::hasta(100_000, || {
                    indice = reg.leer32(rx::COLA_ENTRADA);
                    indice != u32::MAX
                });
                let i = indice as usize;
                if indice == u32::MAX || i % 4 != 0 || i.saturating_add(12) > reg.largo() {
                    return Err(FalloOrden::nuevo(ClaseFallo::NoLista, format!("el firmware no dio lugar en su cola ({:#010x})", indice)));
                }
                reg.escribir32(i, bus as u32);
                reg.escribir32(i + 4, (bus >> 32) as u32);
                reg.escribir32(i + 8, largo as u32);
                reg.escribir32(rx::COLA_ENTRADA, indice);
            }
            Interfaz::Tipo1 => {
                // Delante de la FIB va su descripción.
                let x = d - 32;
                self.fibs.poner_cero(x, 32);
                self.fibs.escribir::<u32>(x, bus as u32);
                self.fibs.escribir::<u32>(x + 4, (bus >> 32) as u32);
                self.fibs.escribir::<u32>(x + 8, largo as u32);
                self.fibs.escribir::<u32>(x + 12, ((n as u32) << 2) + 1);
                dma::publicar();
                let tamano = ((largo + 32 + 127) / 128 - 1).min(31) as u64;
                self.chip.reg.escribir64(src::COLA_BAJA, (bus - 32) | tamano);
            }
            Interfaz::Tipo2 | Interfaz::Tipo3 => {
                dma::publicar();
                let tamano = ((largo + 127) / 128 - 1).min(31) as u64;
                self.chip.reg.escribir64(src::COLA_BAJA, bus | tamano);
            }
        }
        Ok(())
    }

    /// Entrega una orden nativa (ya armada, sin cabecera de FIB).
    fn entregar_nativa(&mut self, n: usize, datos: &[u8], leidos: usize) {
        let d = self.lugar(n);
        let bus = self.fibs.bus_en(d);
        self.fibs.poner_cero(d, fib::NATIVA);
        self.fibs.copiar_a(d, datos);
        dma::publicar();
        let tamano = ((leidos + 127) / 128).saturating_sub(1).min(31) as u64;
        self.chip.reg.escribir64(src::COLA_NATIVA_BAJA, bus | tamano);
    }

    /// Manda una FIB propia y devuelve la respuesta (lo que sigue a la
    /// cabecera, hasta `respuesta` bytes).
    pub(crate) fn pedir(&mut self, que: &str, orden: u16, datos: &[u8], respuesta: usize) -> Result<Vec<u8>, Fallo> {
        if self.propia_perdida {
            return Err(Fallo::plazo(&format!("{}: una orden anterior sigue dentro del firmware", que)));
        }
        let n = self.fib_propia();
        let d = self.lugar(n) + fib::CABECERA;
        self.fibs.poner_cero(d, respuesta.min(self.fib_maximo - fib::CABECERA));
        self.contestada = None;
        self.entregar(n, orden, datos, false).map_err(|f| Fallo::protocolo(format!("{}: {}", que, f)))?;
        self.esperar_propia(que)?;
        dma::recoger();
        let mut v = alloc::vec![0u8; respuesta.min(self.fib_maximo - fib::CABECERA)];
        self.fibs.copiar_de(d, &mut v);
        // Una respuesta rápida solo dice «bien».
        if self.contestada == Some(true) {
            v.fill(0);
        }
        Ok(v)
    }

    fn esperar_propia(&mut self, que: &str) -> Result<(), Fallo> {
        espera::hasta(PLAZO_PROPIO_US, || {
            self.cosechar();
            self.contestada.is_some() || self.chip.falla().is_some()
        });
        if self.contestada.is_some() {
            return Ok(());
        }
        self.propia_perdida = true;
        match self.chip.falla() {
            Some(f) => Err(f.en(que)),
            None => Err(Fallo::plazo(que)),
        }
    }

    // --- Colas de productor y consumidor -----------------------------------------------

    fn cabeza(&self, cola: usize) -> (u32, u32) {
        (self.com.leer32(COM_CABEZAS + cola * 8), self.com.leer32(COM_CABEZAS + cola * 8 + 4))
    }

    fn entrada(cola: usize, indice: u32) -> usize {
        let antes: u32 = COLAS.iter().take(cola).sum();
        COM_ENTRADAS + (antes + indice) as usize * 8
    }

    /// Agrega una entrada a una cola que consume el firmware.
    fn encolar(&mut self, cola: usize, tamano: u32, direccion: u32) -> bool {
        let entradas = COLAS[cola];
        let (productor, consumidor) = self.cabeza(cola);
        let indice = if productor >= entradas { 0 } else { productor };
        if indice.wrapping_add(1) == consumidor {
            return false;
        }
        let d = Self::entrada(cola, indice);
        self.com.escribir::<u32>(d, tamano);
        self.com.escribir::<u32>(d + 4, direccion);
        dma::publicar();
        self.com.escribir::<u32>(COM_CABEZAS + cola * 8, indice + 1);
        dma::publicar();
        true
    }

    /// Saca la siguiente entrada de una cola que llena el firmware.
    fn desencolar(&mut self, cola: usize) -> Option<(u32, u32)> {
        let entradas = COLAS[cola];
        let (productor, consumidor) = self.cabeza(cola);
        if productor == consumidor {
            return None;
        }
        dma::recoger();
        let indice = if consumidor >= entradas { 0 } else { consumidor };
        let d = Self::entrada(cola, indice);
        let v = (self.com.leer32(d), self.com.leer32(d + 4));
        let llena = productor.wrapping_add(1) == consumidor;
        self.com.escribir::<u32>(COM_CABEZAS + cola * 8 + 4, indice + 1);
        if llena {
            let timbre = if cola == COLA_AVISOS { 1 << 3 } else { 1 << 4 };
            self.chip.reg.escribir32(rx::TIMBRE_ENTRADA, timbre);
        }
        Some(v)
    }

    /// Las órdenes que manda el adaptador por su cola: se anotan y se contestan.
    fn avisos_del_productor(&mut self) {
        for _ in 0..16 {
            let Some((_, direccion)) = self.desencolar(COLA_AVISOS) else { break };
            self.cambiaron = true;
            let d = direccion.wrapping_sub(self.com.bus_en(COM_AVISOS) as u32) as usize;
            if d > 4096 - 512 || d % 4 != 0 {
                continue;
            }
            let estado = self.com.leer32(d + cab::ESTADO);
            let emisor = self.com.leer32(d + cab::DIRECCION_EMISOR);
            self.com.escribir::<u32>(d + fib::CABECERA, 0);
            self.com.escribir::<u32>(d + cab::ESTADO, estado | fib::PROCESADO_ANFITRION);
            self.com.escribir::<u32>(d + cab::DIRECCION_RECEPTOR, emisor);
            let largo = (fib::CABECERA + 4) as u32;
            if self.encolar(COLA_CONTESTAR, largo, emisor) {
                self.chip.reg.escribir32(rx::TIMBRE_ENTRADA, 1 << 2);
            }
        }
    }

    // --- Respuestas --------------------------------------------------------------------

    /// Recoge lo que el firmware haya terminado.
    fn cosechar(&mut self) {
        let total = self.datos + 2;
        match self.interfaz {
            Interfaz::Productor => {
                for _ in 0..total {
                    let Some((_, direccion)) = self.desencolar(COLA_RESPUESTAS) else { break };
                    self.terminada((direccion >> 2) as usize, direccion & 1 != 0);
                }
            }
            Interfaz::Mensaje => {
                for _ in 0..total * 2 {
                    let mut v = self.chip.reg.leer32(rx::COLA_SALIDA);
                    if v == u32::MAX {
                        v = self.chip.reg.leer32(rx::COLA_SALIDA);
                    }
                    if v == u32::MAX {
                        break;
                    }
                    if v & 2 != 0 {
                        self.cambiaron = true;
                        if v != 0xffff_fffe {
                            self.chip.reg.escribir32(rx::COLA_SALIDA, v & !2);
                            self.chip.reg.escribir32(rx::TIMBRE_SALIDA, 1 << 2);
                        }
                    } else {
                        self.terminada((v >> 2) as usize, v & 1 != 0);
                    }
                }
            }
            _ => {
                for _ in 0..total {
                    let d = COM_RESPUESTAS + self.posicion * 4;
                    let v = self.com.leer32(d) & 0x7fff_ffff;
                    if v & 0xffff == 0 {
                        break;
                    }
                    dma::recoger();
                    self.com.escribir::<u32>(d, 0);
                    self.posicion = (self.posicion + 1) % total;
                    self.terminada(((v & 0xffff) >> 2) as usize, v & 0x4000_0000 != 0);
                }
            }
        }
    }

    fn terminada(&mut self, n: usize, rapida: bool) {
        dma::recoger();
        if n == self.fib_propia() {
            if self.propia_perdida {
                self.propia_perdida = false;
            } else {
                self.contestada = Some(rapida);
            }
            return;
        }
        if n == self.fib_avisos() {
            self.aviso_dentro = false;
            self.cambiaron = true;
            let estado = self.fibs.leer32(self.lugar(n) + cab::ESTADO);
            // Sigue pidiendo mientras el firmware tenga más que contar.
            if estado & fib::NO_HAY_MAS_AVISOS == 0 && !self.sa {
                self.pedir_suceso();
            }
            return;
        }
        let Some(r) = self.ranuras.get_mut(n).and_then(Option::take) else { return };
        let fin = self.resultado(n, r, rapida);
        self.sueltas.push(Hecho { ranura: n as u16, fin });
    }

    fn resultado(&mut self, n: usize, r: Ranura, rapida: bool) -> Final {
        let bien = Final::Scsi(Resultado { estado: scsi::estado::BIEN, sentido: Vec::new(), resto: 0 });
        if rapida {
            return bien;
        }
        let con_sentido = |clave, asc, ascq| {
            Final::Scsi(Resultado { estado: scsi::estado::REVISAR, sentido: hba::util::sentido_fijo(clave, asc, ascq), resto: r.largo })
        };
        let fallo = |clase, texto: String| Final::Fallo(FalloOrden::nuevo(clase, texto));
        let base = self.lugar(n);
        match r.clase {
            Clase::Bloques => match self.fibs.leer32(base + fib::CABECERA) {
                0 => bien,
                // Preparándose, y error del medio.
                72 => con_sentido(0x2, 0x04, 0x01),
                8 => con_sentido(0x3, 0x11, 0x00),
                e => fallo(ClaseFallo::Aparato, format!("el volumen contestó el estado {}", e)),
            },
            Clase::Vaciado => match self.fibs.leer32(base + fib::CABECERA) {
                218 => bien,
                e => fallo(ClaseFallo::Aparato, format!("el vaciado de la caché contestó el estado {}", e)),
            },
            Clase::Srb => {
                let mut b = [0u8; 52];
                self.fibs.copiar_de(base + fib::CABECERA, &mut b);
                topologia::respuesta_srb(&b, r.largo)
            }
            Clase::Nativa => {
                let mut b = [0u8; 52];
                self.fibs.copiar_de(base + fib::RESPUESTA_NATIVA, &mut b);
                let (servicio, estado) = (b[12], b[13]);
                let resto = le32(&b, 16).min(r.largo);
                let sentido = b[20..20 + usize::from(b[15]).min(32)].to_vec();
                match (servicio, estado) {
                    (0 | 2 | 3, _) => Final::Scsi(Resultado { estado, sentido, resto }),
                    (1, 0x01 | 0x03) => Final::Repetir,
                    (1, 0x02) => fallo(ClaseFallo::Cancelada, String::from("el firmware abortó la orden")),
                    (1, 0x04 | 0x0e) => {
                        self.cambiaron = true;
                        fallo(ClaseFallo::Ausente, format!("el disco ya no se puede alcanzar (código {:#x})", estado))
                    }
                    (1, 0x51) => Final::Scsi(Resultado { estado: scsi::estado::BIEN, sentido: Vec::new(), resto }),
                    _ => fallo(ClaseFallo::Aparato, format!("respuesta nativa con servicio {} y estado {:#x}", servicio, estado)),
                }
            }
        }
    }

    /// Pide al firmware el siguiente suceso (contesta cuando lo haya).
    fn pedir_suceso(&mut self) {
        if self.aviso_dentro || self.sa {
            return;
        }
        let mut datos = alloc::vec![0u8; self.fib_maximo.min(512) - fib::CABECERA];
        pon32(&mut datos, 0, fib::PEDIR_SUCESO);
        let n = self.fib_avisos();
        self.aviso_dentro = self.entregar(n, fib::PEDIR_AVISO, &datos, false).is_ok();
    }

    // --- Órdenes -----------------------------------------------------------------------

    fn mandar_volumen(&mut self, n: usize, cid: u32, p: &Pedido<'_>) -> Result<Clase, FalloOrden> {
        if matches!(p.cdb.first(), Some(0x35 | 0x91)) {
            self.entregar(n, fib::CONTENEDOR, &fib::vaciar(cid), false)?;
            return Ok(Clase::Vaciado);
        }
        let Some((escribir, lba, _)) = lectura_escritura(p.cdb) else {
            return Err(FalloOrden::no_soportado("una orden SCSI sobre un volumen"));
        };
        let forzada = escribir && p.cdb.first().is_some_and(|&c| c != 0x0a) && p.cdb.get(1).is_some_and(|b| b & 0x8 != 0);
        let (orden, datos) = match self.interfaz {
            Interfaz::Tipo2 | Interfaz::Tipo3 => (fib::BRUTA_2, fib::bruta_2(cid as u16, lba, p.largo, escribir, forzada, p.tramos)),
            Interfaz::Mensaje | Interfaz::Tipo1 => (fib::BRUTA, fib::bruta(cid as u16, lba, p.largo, escribir, forzada, p.tramos)),
            Interfaz::Productor => {
                let Ok(lba) = u32::try_from(lba) else {
                    return Err(FalloOrden::no_soportado("pasar de los 2^32 bloques con este firmware"));
                };
                (fib::CONTENEDOR, fib::bloques(cid, lba, p.largo, escribir, p.tramos))
            }
        };
        self.entregar(n, orden, &datos, true)?;
        Ok(Clase::Bloques)
    }

    fn mandar_fisico(&mut self, n: usize, f: Fisico, p: &Pedido<'_>) -> Result<Clase, FalloOrden> {
        if let Some(asa) = f.asa {
            if p.tramos.len() > fib::NATIVA_TRAMOS {
                return Err(FalloOrden::nuevo(ClaseFallo::Argumento, format!("{} tramos en una orden", p.tramos.len())));
            }
            let direccion = match p.direccion {
                Sentido::Ninguno => 0,
                Sentido::DelAparato => 1,
                Sentido::AlAparato => 2,
            };
            let bus = self.fibs.bus_en(self.lugar(n));
            let (b, leidos) = fib::nativa(asa, ((n as u32) << 2) + 1, p.cdb, direccion, p.largo, p.tramos, bus);
            self.entregar_nativa(n, &b, leidos);
            return Ok(Clase::Nativa);
        }
        let srb = fib::Srb {
            funcion: fib::SRB_EJECUTAR,
            canal: f.canal,
            objetivo: f.objetivo,
            lun: 0,
            plazo_s: (p.plazo_ms / 1000).max(1),
            banderas: match p.direccion {
                Sentido::Ninguno => 0,
                Sentido::DelAparato => 0x40,
                Sentido::AlAparato => 0x80,
            },
            cdb: p.cdb,
        };
        let orden = if self.sa { fib::SCSI_64 } else { fib::SCSI_32 };
        self.entregar(n, orden, &srb.armar(p.tramos, self.sa), true)?;
        Ok(Clase::Srb)
    }

    /// Manda un SRB propio y devuelve su respuesta. Los datos van a `propio`.
    pub(crate) fn srb(&mut self, que: &str, srb: &fib::Srb<'_>, largo: usize) -> Result<Vec<u8>, Fallo> {
        let largo = largo.min(BYTES_PROPIO);
        self.propio.poner_cero(0, BYTES_PROPIO);
        let tramos = [Tramo { bus: self.propio.bus(), largo }];
        let orden = if self.sa { fib::SCSI_64 } else { fib::SCSI_32 };
        let datos = srb.armar(if largo == 0 { &[] } else { &tramos }, self.sa);
        let r = self.pedir(que, orden, &datos, 52)?;
        match topologia::respuesta_srb(&r, largo as u32) {
            Final::Scsi(s) if s.estado == scsi::estado::BIEN => {
                let mut v = alloc::vec![0u8; largo - (s.resto as usize).min(largo)];
                self.propio.copiar_de(0, &mut v);
                Ok(v)
            }
            Final::Scsi(s) => Err(Fallo::protocolo(format!("{}: estado SCSI {:#x}", que, s.estado))),
            Final::Fallo(f) => Err(Fallo::protocolo(format!("{}: {}", que, f))),
            Final::Repetir => Err(Fallo::protocolo(format!("{}: el firmware pidió repetir", que))),
        }
    }
}

impl Adaptador for Aacraid {
    fn dma(&self) -> Dma {
        self.dma.clone()
    }

    fn modo_interrupcion(&self) -> ModoInterrupcion {
        self.vectores.modo()
    }

    fn ranuras(&self) -> u16 {
        self.datos as u16
    }

    fn simular(&mut self, destino: u64, cdb: &[u8]) -> Option<Result<Vec<u8>, (u8, u8, u8)>> {
        let cid = u32::try_from(destino).ok()?;
        self.volumenes.get(&cid).map(|v| v.contestar(cid, cdb))
    }

    fn mandar(&mut self, p: &Pedido<'_>) -> Result<(), FalloOrden> {
        let n = usize::from(p.ranura);
        if self.ranuras.get(n).is_none_or(Option::is_some) {
            return Err(FalloOrden::nuevo(ClaseFallo::NoLista, format!("la ranura {} no está libre", n)));
        }
        if p.cdb.len() > 16 {
            return Err(FalloOrden::no_soportado("un CDB de más de 16 bytes en este controlador"));
        }
        let ausente = || FalloOrden::nuevo(ClaseFallo::Ausente, "el controlador ya no la presenta");
        let clase = if p.destino < 1 << 32 {
            let cid = p.destino as u32;
            if !self.volumenes.contains_key(&cid) {
                return Err(ausente());
            }
            self.mandar_volumen(n, cid, p)?
        } else {
            let f = *self.fisicos.get(&p.destino).ok_or_else(ausente)?;
            self.mandar_fisico(n, f, p)?
        };
        if let Some(r) = self.ranuras.get_mut(n) {
            *r = Some(Ranura { clase, largo: p.largo });
        }
        Ok(())
    }

    fn recoger(&mut self, hechos: &mut Vec<Hecho>) {
        self.cosechar();
        hechos.append(&mut self.sueltas);
    }

    fn atender(&mut self, numero: u32) {
        match self.interfaz {
            Interfaz::Productor => {
                let reg = &self.chip.reg;
                let timbres = reg.leer32(rx::TIMBRE_SALIDA);
                if timbres != u32::MAX && timbres != 0 {
                    reg.escribir32(rx::TIMBRE_SALIDA, timbres);
                    if timbres & (1 << 1) != 0 {
                        self.avisos_del_productor();
                    }
                }
                self.cosechar();
            }
            // La línea baja al vaciar la cola.
            Interfaz::Mensaje => self.cosechar(),
            _ => {
                let reg = &self.chip.reg;
                let aviso = if self.chip.msix {
                    let t = reg.leer32(src::TIMBRE_SALIDA_MSI);
                    t != u32::MAX && t & src::AVISO_MSI != 0
                } else {
                    let t = reg.leer32(src::TIMBRE_SALIDA);
                    if t & src::RESPUESTA_DE_ENERGIA != 0 {
                        reg.escribir32(src::TIMBRE_SALIDA_LIMPIAR, src::RESPUESTA_DE_ENERGIA);
                        false
                    } else {
                        reg.escribir32(src::TIMBRE_SALIDA_LIMPIAR, t);
                        (t >> src::CORRIMIENTO_SALIDA) & src::AVISO_PENDIENTE != 0
                    }
                };
                let _ = reg.leer32(src::MASCARA);
                if aviso {
                    self.cambiaron = true;
                    if self.sa {
                        let sucesos = self.chip.reg.leer32(src::SCR0);
                        self.chip.reg.escribir32(self.chip.unidad.buzon(), sucesos);
                        self.chip.reg.escribir32(src::TIMBRE_ENTRADA, src::AVISO_ATENDIDO);
                    } else {
                        self.pedir_suceso();
                    }
                    if self.chip.msix {
                        let v = self.chip.reg.leer32(src::TIMBRE_ENTRADA);
                        self.chip.reg.escribir32(src::TIMBRE_ENTRADA, v | 0x20);
                    }
                }
                self.cosechar();
            }
        }
        let _ = self.vectores.confirmar(numero);
    }

    fn revisar(&mut self) -> Result<(), Fallo> {
        if self.chip.ausente() {
            self.ausente = true;
            return Ok(());
        }
        match self.chip.falla() {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    fn cambios(&mut self) -> bool {
        core::mem::take(&mut self.cambiaron)
    }

    fn listar(&mut self) -> Result<Vec<Hallado>, Fallo> {
        topologia::listar(self)
    }

    fn reiniciar_destino(&mut self, destino: u64) -> Result<(), Fallo> {
        let Some(f) = self.fisicos.get(&destino).copied() else {
            return Err(Fallo::no_soportado("reiniciar un volumen: se reinicia el controlador"));
        };
        match f.asa {
            Some(asa) => {
                if self.propia_perdida {
                    return Err(Fallo::plazo("reiniciar el disco: una orden anterior sigue dentro del firmware"));
                }
                let n = self.fib_propia();
                let bus = self.fibs.bus_en(self.lugar(n));
                let b = fib::reinicio_nativo(asa, ((n as u32) << 2) + 1, bus);
                self.contestada = None;
                self.entregar_nativa(n, &b, b.len());
                self.esperar_propia("reiniciar el disco")?;
                if self.contestada == Some(false) {
                    let servicio = self.fibs.leer32(self.lugar(n) + fib::RESPUESTA_NATIVA + 12) & 0xff;
                    if !matches!(servicio, 0 | 2 | 3) {
                        return Err(Fallo::protocolo(format!("el firmware rechazó el reinicio del disco (servicio {})", servicio)));
                    }
                }
                Ok(())
            }
            None => {
                let srb = fib::Srb {
                    funcion: fib::SRB_REINICIAR_APARATO,
                    canal: f.canal,
                    objetivo: f.objetivo,
                    lun: 0,
                    plazo_s: 30,
                    banderas: 0,
                    cdb: &[],
                };
                self.srb("reiniciar el disco", &srb, 0).map(|_| ())
            }
        }
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.chip.reiniciar(self.suave)?;
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        self.arrancar()
    }

    fn vaciar_cache(&mut self) -> Result<(), Fallo> {
        let cids: Vec<u32> = self.volumenes.keys().copied().collect();
        let mut primero = Ok(());
        for cid in cids {
            let r = self.pedir("vaciar la caché", fib::CONTENEDOR, &fib::vaciar(cid), 32);
            let r = r.and_then(|r| match le32(&r, 0) {
                218 => Ok(()),
                e => Err(Fallo::protocolo(format!("vaciar la caché del volumen {}: estado {}", cid, e))),
            });
            if primero.is_ok() {
                primero = r;
            }
        }
        primero
    }

    fn suspender(&mut self) {
        self.apagar();
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("habilitar el bus maestro")?;
        self.apagado = false;
        self.arrancar()?;
        Ok(true)
    }

    fn apagar(&mut self) {
        if self.apagado || self.ausente {
            return;
        }
        self.apagado = true;
        // Cierra los volúmenes: el firmware guarda lo que tenga.
        let _ = self.pedir("cerrar los volúmenes", fib::CONTENEDOR, &fib::cerrar_todo(), 16);
        self.chip.tapar();
        self.chip.fuera_msix();
        let _ = self.aparato.bus_maestro(false);
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn describir(&self) -> String {
        format!(
            "Adaptec (aacraid): unidad {}, comunicación por {}{}, {} órdenes de hasta {} bytes, interrupciones {}; {}; {} volúmenes y {} discos",
            self.chip.unidad.nombre(),
            self.interfaz.nombre(),
            if self.sa { " con firmware SmartRAID" } else { "" },
            self.datos,
            self.fib_maximo,
            self.vectores.nombre(),
            self.texto,
            self.volumenes.len(),
            self.fisicos.len()
        )
    }
}
