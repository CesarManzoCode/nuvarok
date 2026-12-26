//! Una UART 16550 (y sus descendientes) tocada por sus registros: en la placa,
//! en una tarjeta PCI o PCIe. Cada puerto es un `PuertoSerial`; el controlador
//! reparte la interrupción entre los de un aparato. Sin interrupción, se mira
//! mientras alguien espera y cada pocos milisegundos.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::periferico::{
    ErroresSerie, Flujo, InfoSerie, LineasSerie, ModoSerial, PuertoSerial, Rs485,
};
use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};
use nv::sinc::{Condvar, GuardaMutex, Mutex};
use nv::tiempo::{Duracion, Instante, plazo_en};

use crate::serie::Recibido;
use crate::uart::*;

/// El banco de registros de una UART. Lo que no se pueda leer da todos unos.
pub trait Banco: Send {
    fn leer(&self, registro: u16) -> u8;
    fn escribir(&self, registro: u16, valor: u8);
}

/// En puertos de E/S, desde `base` dentro del rango.
pub struct BancoPuertos {
    pub puertos: Arc<Mutex<Box<dyn PuertosEs>>>,
    pub base: u16,
}

impl Banco for BancoPuertos {
    fn leer(&self, registro: u16) -> u8 {
        self.puertos.tomar().leer8(self.base.saturating_add(registro)).unwrap_or(0xff)
    }

    fn escribir(&self, registro: u16, valor: u8) {
        let _ = self.puertos.tomar().escribir8(self.base.saturating_add(registro), valor);
    }
}

/// En memoria, un byte por registro desde `base`. `registros` tiene que cubrir
/// `base + 16`.
pub struct BancoMemoria {
    pub registros: Arc<Registros>,
    pub base: usize,
}

impl Banco for BancoMemoria {
    fn leer(&self, registro: u16) -> u8 {
        self.registros.leer8(self.base + usize::from(registro))
    }

    fn escribir(&self, registro: u16, valor: u8) {
        self.registros.escribir8(self.base + usize::from(registro), valor);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    U8250,
    U16450,
    /// Su cola no sirve.
    U16550,
    U16550A,
    U16650,
    U16750,
    U16850,
    U16950,
    /// Las PCIe de Oxford: un 950 con su propio reloj.
    OxfordPcie,
    ExarXr17c,
    ExarXr17v35x,
}

impl Tipo {
    fn cola(self) -> usize {
        match self {
            Tipo::U8250 | Tipo::U16450 | Tipo::U16550 => 1,
            Tipo::U16550A => 16,
            Tipo::U16650 => 32,
            Tipo::U16750 | Tipo::ExarXr17c => 64,
            Tipo::U16850 | Tipo::U16950 | Tipo::OxfordPcie => 128,
            Tipo::ExarXr17v35x => 256,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Tipo::U8250 => "8250",
            Tipo::U16450 => "16450",
            Tipo::U16550 => "16550",
            Tipo::U16550A => "16550A",
            Tipo::U16650 => "16650",
            Tipo::U16750 => "16750",
            Tipo::U16850 => "16850",
            Tipo::U16950 => "16950",
            Tipo::OxfordPcie => "16950 (Oxford PCIe)",
            Tipo::ExarXr17c => "Exar XR17C15x",
            Tipo::ExarXr17v35x => "Exar XR17V35x",
        }
    }

    /// Si el chip hace el RTS/CTS con su registro EFR.
    fn flujo_por_efr(self) -> bool {
        matches!(self, Tipo::U16650 | Tipo::U16850 | Tipo::U16950 | Tipo::OxfordPcie) || self.exar()
    }

    fn exar(self) -> bool {
        matches!(self, Tipo::ExarXr17c | Tipo::ExarXr17v35x)
    }
}

/// En los Exar, EFR está aparte, sin el desvío de LCR.
const EXAR_EFR: u16 = 9;
const EXAR_DORMIR: u16 = 0x8b;
/// La fracción del divisor de los XR17V35x, donde otros tienen FCR, con DLAB.
const EXAR_DLD: u16 = 2;

/// Escribe el registro EFR. Deja LCR cambiado en los que lo necesitan para verlo.
fn poner_efr(tipo: Tipo, b: &dyn Banco, valor: u8) {
    if tipo.exar() {
        b.escribir(EXAR_EFR, valor);
    } else {
        b.escribir(LCR, LCR_EXTENDIDO);
        b.escribir(EFR, valor);
    }
}

// Registro de control por índice de los 16950.
const ICR: u16 = 5;
const ACR: u8 = 0x00;
const CPR: u8 = 0x01;
const TCR: u8 = 0x02;
const CKS: u8 = 0x03;
const ID1: u8 = 0x08;
const ACR_LEER_ICR: u8 = 0x40;
/// En las Oxford PCIe, MCR[7] activa el preescalador.
const MCR_PREESCALA: u8 = 0x80;

fn icr_poner(b: &dyn Banco, indice: u8, valor: u8) {
    b.escribir(SCR, indice);
    b.escribir(ICR, valor);
}

fn icr_leer(b: &dyn Banco, indice: u8) -> u8 {
    icr_poner(b, ACR, ACR_LEER_ICR);
    b.escribir(SCR, indice);
    let v = b.leer(ICR);
    icr_poner(b, ACR, 0);
    v
}

fn divisor_actual(b: &dyn Banco) -> u16 {
    u16::from(b.leer(DLL)) | u16::from(b.leer(DLM)) << 8
}

fn poner_divisor(b: &dyn Banco, d: u16) {
    b.escribir(DLL, d as u8);
    b.escribir(DLM, (d >> 8) as u8);
}

/// Si hay una UART: su registro de interrupciones guarda lo que se le pone.
pub fn existe(b: &dyn Banco) -> bool {
    let antes = b.leer(IER);
    b.escribir(IER, 0);
    let nada = b.leer(IER) & 0x0f;
    b.escribir(IER, 0x0f);
    let todo = b.leer(IER) & 0x0f;
    b.escribir(IER, antes);
    nada == 0 && todo == 0x0f
}

/// Qué UART es. Con `consola`, el puerto por el que el núcleo escribe: no se le
/// toca el divisor ni el lazo, y se toma por un 16550A.
pub fn detectar(b: &dyn Banco, consola: bool) -> Option<Tipo> {
    if !existe(b) {
        return None;
    }
    if consola {
        return Some(Tipo::U16550A);
    }
    let mcr = b.leer(MCR);
    let lcr = b.leer(LCR);
    b.escribir(MCR, MCR_LAZO | MCR_OUT2 | MCR_RTS);
    let msr = b.leer(MSR) & 0xf0;
    b.escribir(MCR, mcr);
    if msr != 0x90 {
        return None;
    }
    b.escribir(LCR, LCR_EXTENDIDO);
    b.escribir(EFR, 0);
    b.escribir(LCR, 0);
    b.escribir(FCR, FCR_ACTIVAR);
    let tipo = match b.leer(IIR) & 0xc0 {
        0x00 => {
            let guardado = b.leer(SCR);
            b.escribir(SCR, 0xa5);
            let uno = b.leer(SCR);
            b.escribir(SCR, 0x5a);
            let dos = b.leer(SCR);
            b.escribir(SCR, guardado);
            if uno == 0xa5 && dos == 0x5a { Tipo::U16450 } else { Tipo::U8250 }
        }
        0xc0 => detectar_con_cola(b),
        _ => Tipo::U16550,
    };
    b.escribir(LCR, lcr);
    b.escribir(IER, 0);
    let _ = b.leer(RBR);
    Some(tipo)
}

fn detectar_con_cola(b: &dyn Banco) -> Tipo {
    b.escribir(LCR, LCR_DLAB);
    if b.leer(EFR) == 0 {
        // Un 650 tiene EFR donde otros tienen FCR.
        b.escribir(EFR, 0xa8);
        let es_650 = b.leer(EFR) != 0;
        b.escribir(EFR, 0);
        return if es_650 { Tipo::U16650 } else { Tipo::U16550A };
    }
    b.escribir(LCR, LCR_EXTENDIDO);
    if b.leer(EFR) == 0 {
        // La familia con registro EFR: 650, 850 y 950.
        b.escribir(EFR, EFR_MEJORADO);
        b.escribir(LCR, 0);
        let (uno, dos, tres) = (icr_leer(b, ID1), icr_leer(b, ID1 + 1), icr_leer(b, ID1 + 2));
        if uno == 0x16 && dos == 0xc9 && matches!(tres, 0x50 | 0x52 | 0x54) {
            return Tipo::U16950;
        }
        // El 850 dice quién es en el divisor puesto en cero.
        b.escribir(LCR, LCR_DLAB);
        let antes = divisor_actual(b);
        poner_divisor(b, 0);
        let id = divisor_actual(b) >> 8;
        poner_divisor(b, antes);
        return if matches!(id, 0x10 | 0x12 | 0x14) { Tipo::U16850 } else { Tipo::U16650 };
    }
    // El 750 pasa a 64 bytes solo si se le pide con el pestillo abierto.
    b.escribir(LCR, 0);
    b.escribir(FCR, FCR_ACTIVAR | 0x20);
    let cerrado = b.leer(IIR) & 0xe0;
    b.escribir(FCR, FCR_ACTIVAR);
    b.escribir(LCR, LCR_DLAB);
    b.escribir(FCR, FCR_ACTIVAR | 0x20);
    let abierto = b.leer(IIR) & 0xe0;
    b.escribir(FCR, FCR_ACTIVAR);
    b.escribir(LCR, 0);
    if cerrado == 0xc0 && abierto == 0xe0 { Tipo::U16750 } else { Tipo::U16550A }
}

/// Lo que se guarda de lo que llega y de lo que falta mandar.
const MAX_ENTRADA: usize = 16 * 1024;
const MAX_SALIDA: usize = 16 * 1024;
/// Vueltas al vaciar la cola del chip en una pasada.
const MAX_PASADA: usize = 1024;
const MAX_CORTE_MS: u32 = 5_000;
const XON: u8 = 0x11;
const XOFF: u8 = 0x13;

struct Estado {
    banco: Box<dyn Banco>,
    abierto: bool,
    modo: ModoSerial,
    lcr: u8,
    /// Lo que pidió el programa.
    dtr: bool,
    rts: bool,
    ier: u8,
    msr: u8,
    entrada: VecDeque<u8>,
    salida: VecDeque<u8>,
    /// Se le pidió al otro que pare.
    frenado: bool,
    /// El otro mandó XOFF.
    detenido: bool,
    por_mandar: Option<u8>,
    rs485: Option<Rs485>,
    /// Mandando en RS-485 sin querer oírse.
    sordo: bool,
    recibido: Recibido,
    /// `(IER, LCR, MCR, DLL, DLM)` de antes de abrir.
    guardado: Option<[u8; 5]>,
    /// Con qué se despierta al servicio al abrir, para que arme su temporizador.
    despertador: Option<(Avisos, u32)>,
}

/// Un puerto.
pub struct Uart {
    estado: Mutex<Estado>,
    cambio: Condvar,
    tipo: Tipo,
    /// La velocidad con divisor 1.
    base: u32,
    consola: bool,
    con_interrupcion: AtomicBool,
    retirado: AtomicBool,
}

impl Uart {
    pub fn nueva(banco: Box<dyn Banco>, tipo: Tipo, base: u32, consola: bool) -> Uart {
        let estado = Estado {
            banco,
            abierto: false,
            modo: ModoSerial::default(),
            lcr: 3,
            dtr: false,
            rts: false,
            ier: 0,
            msr: 0,
            entrada: VecDeque::new(),
            salida: VecDeque::new(),
            frenado: false,
            detenido: false,
            por_mandar: None,
            rs485: None,
            sordo: false,
            recibido: Recibido::default(),
            guardado: None,
            despertador: None,
        };
        Uart {
            estado: Mutex::new(estado),
            cambio: Condvar::new(),
            tipo,
            base,
            consola,
            con_interrupcion: AtomicBool::new(false),
            retirado: AtomicBool::new(false),
        }
    }

    /// Que la interrupción del aparato está atada: los puertos la usan.
    pub fn usar_interrupcion(&self, si: bool) {
        self.con_interrupcion.store(si, Ordering::Release);
    }

    /// El puerto se abre en el hilo de un programa: con este aviso el del
    /// servicio se entera y vuelve a calcular cuándo mirar.
    pub fn avisar_al_abrir(&self, avisos: Avisos, numero: u32) {
        self.estado.tomar().despertador = Some((avisos, numero));
    }

    pub fn tipo(&self) -> Tipo {
        self.tipo
    }

    pub fn abierta(&self) -> bool {
        self.estado.tomar().abierto
    }

    pub fn retirar(&self) {
        self.retirado.store(true, Ordering::Release);
        self.cambio.avisar_todos();
    }

    fn vivo(&self) -> Result<(), Fallo> {
        if self.retirado.load(Ordering::Acquire) {
            return Err(Fallo::ausente("el puerto serie"));
        }
        Ok(())
    }

    /// El aviso de interrupción: `true` si era de este puerto.
    pub fn atender(&self) -> bool {
        let mut e = self.estado.tomar();
        if !e.abierto {
            return false;
        }
        let mut mio = false;
        for _ in 0..8 {
            // El bit 0 en uno dice que no hay nada pendiente.
            if e.banco.leer(IIR) & 1 != 0 {
                break;
            }
            mio = true;
            self.mover(&mut e);
        }
        if mio {
            self.cambio.avisar_todos();
        }
        mio
    }

    /// Mirada sin interrupción.
    pub fn sondear(&self) {
        let mut e = self.estado.tomar();
        if e.abierto {
            self.mover(&mut e);
            self.cambio.avisar_todos();
        }
    }

    fn puede_mandar(&self, e: &Estado) -> bool {
        match e.modo.flujo {
            Flujo::Ninguno => true,
            Flujo::XonXoff => !e.detenido,
            // Con EFR o AFE lo retiene el propio chip.
            Flujo::RtsCts => self.tipo.flujo_por_efr() || self.tipo == Tipo::U16750 || e.msr & 0x10 != 0,
            Flujo::DtrDsr => e.msr & 0x20 != 0,
        }
    }

    fn poner_mcr(&self, e: &Estado) {
        let mut v = if self.tipo == Tipo::OxfordPcie { MCR_PREESCALA } else { 0 };
        // OUT2 abre la línea de interrupción en las de PC.
        v |= MCR_OUT2;
        if e.dtr && !(e.frenado && e.modo.flujo == Flujo::DtrDsr) {
            v |= MCR_DTR;
        }
        if e.rts && !(e.frenado && e.modo.flujo == Flujo::RtsCts) {
            v |= MCR_RTS;
        }
        if e.modo.flujo == Flujo::RtsCts && self.tipo == Tipo::U16750 {
            v |= MCR_AFE;
        }
        e.banco.escribir(MCR, v);
    }

    /// Frena o suelta al otro según lo que haya sin leer.
    fn regular(&self, e: &mut Estado) {
        let frenar = e.entrada.len() > MAX_ENTRADA * 3 / 4;
        let soltar = e.entrada.len() < MAX_ENTRADA / 4;
        if (frenar && !e.frenado) || (soltar && e.frenado) {
            e.frenado = frenar;
            match e.modo.flujo {
                Flujo::XonXoff => e.por_mandar = Some(if frenar { XOFF } else { XON }),
                Flujo::RtsCts | Flujo::DtrDsr => self.poner_mcr(e),
                Flujo::Ninguno => {}
            }
        }
    }

    /// Pasa lo que haya entre el chip y las colas.
    fn mover(&self, e: &mut Estado) {
        let mut lsr = e.banco.leer(LSR);
        if lsr == 0xff && e.banco.leer(IIR) == 0xff {
            return;
        }
        for _ in 0..MAX_PASADA {
            anotar(lsr, &mut e.recibido);
            if lsr & (LSR_DATOS | LSR_CORTE) == 0 {
                break;
            }
            let b = e.banco.leer(RBR);
            if e.modo.flujo == Flujo::XonXoff && (b == XON || b == XOFF) {
                e.detenido = b == XOFF;
            } else if !e.sordo && lsr & LSR_CORTE == 0 {
                if e.entrada.len() < MAX_ENTRADA {
                    e.entrada.push_back(b);
                } else {
                    e.recibido.errores.desborde = e.recibido.errores.desborde.saturating_add(1);
                }
            }
            lsr = e.banco.leer(LSR);
        }
        e.msr = e.banco.leer(MSR);
        self.regular(e);
        if lsr & LSR_THR_VACIO != 0 {
            if let Some(c) = e.por_mandar.take() {
                e.banco.escribir(THR, c);
            } else if self.puede_mandar(e) {
                for _ in 0..self.tipo.cola() {
                    let Some(b) = e.salida.pop_front() else { break };
                    e.banco.escribir(THR, b);
                }
            }
        }
        if self.con_interrupcion.load(Ordering::Acquire) {
            let mandando = e.por_mandar.is_some() || (!e.salida.is_empty() && self.puede_mandar(e));
            let ier = IER_DATOS | IER_LINEA | IER_MODEM | if mandando { IER_VACIO } else { 0 };
            if ier != e.ier {
                e.ier = ier;
                e.banco.escribir(IER, ier);
            }
        }
    }

    /// Espera hasta el aviso o `fin`; sin interrupción, un milisegundo y mira.
    fn esperar<'a>(&self, mut e: GuardaMutex<'a, Estado>, fin: Instante) -> GuardaMutex<'a, Estado> {
        let ahora = Instante::ahora();
        let mut falta = fin.duracion_desde(ahora);
        if !self.con_interrupcion.load(Ordering::Acquire) {
            falta = Duracion::desde_ms(1);
        }
        e = self.cambio.esperar_hasta(e, plazo_en(falta)).0;
        if !self.con_interrupcion.load(Ordering::Acquire) {
            self.mover(&mut e);
        }
        e
    }

    fn mandar_todo(&self, datos: &[u8], fin: Instante) -> Result<(), Fallo> {
        let mut resto = datos;
        let mut e = self.estado.tomar();
        loop {
            self.vivo()?;
            if !e.abierto {
                return Err(Fallo::nuevo(Causa::Argumento, "el puerto no está abierto"));
            }
            let cabe = MAX_SALIDA.saturating_sub(e.salida.len()).min(resto.len());
            let (ahora, despues) = resto.split_at(cabe);
            e.salida.extend(ahora.iter().copied());
            resto = despues;
            self.mover(&mut e);
            if resto.is_empty() && e.salida.is_empty() {
                return Ok(());
            }
            if fin.vencido() {
                e.salida.clear();
                return Err(Fallo::plazo("escribir en el puerto serie"));
            }
            e = self.esperar(e, fin);
        }
    }

    /// Espera a que el último bit salga del registro de desplazamiento.
    fn esperar_transmisor(&self, fin: Instante) -> Result<(), Fallo> {
        loop {
            {
                let mut e = self.estado.tomar();
                if e.salida.is_empty() {
                    let lsr = e.banco.leer(LSR);
                    // Leerlo borra los errores: se cuentan aquí.
                    anotar(lsr, &mut e.recibido);
                    if lsr & LSR_VACIO != 0 {
                        return Ok(());
                    }
                }
            }
            if fin.vencido() {
                return Err(Fallo::plazo("vaciar el transmisor"));
            }
            espera::pausa_ms(1);
            self.sondear();
        }
    }

    /// La línea de dirección del bus RS-485.
    fn direccion_bus(&self, enviando: bool, r: Rs485) {
        let mut e = self.estado.tomar();
        e.rts = r.rts_al_enviar == enviando;
        self.poner_mcr(&e);
        if !r.recibir_al_enviar {
            // Lo que quede de eco se tira antes de volver a oír.
            if !enviando {
                self.mover(&mut e);
            }
            e.sordo = enviando;
        }
    }

    /// `(TCR de Oxford o fracción de Exar, divisor, velocidad que queda)`.
    fn divisor(&self, baudios: u32) -> Result<(u8, u16, u32), Fallo> {
        let fuera = || Fallo::nuevo(Causa::Argumento, format!("esta UART no genera {} baudios", baudios));
        if baudios == 0 {
            return Err(fuera());
        }
        // Las Oxford PCIe muestrean de a 16 o, para ir más rápido, de a 4.
        let (tcr, base) = if self.tipo == Tipo::OxfordPcie {
            if baudios <= self.base / 4 { (0u8, self.base / 4) } else { (4, self.base) }
        } else {
            (0, self.base)
        };
        // Los XR17V35x dividen en dieciseisavos.
        let partes: u64 = if self.tipo == Tipo::ExarXr17v35x { 16 } else { 1 };
        let escalada = u64::from(base) * partes;
        let cociente = (escalada + u64::from(baudios / 2)) / u64::from(baudios);
        let d = u16::try_from(cociente / partes).ok().filter(|d| *d != 0).ok_or_else(fuera)?;
        let extra = if partes == 16 { (cociente % 16) as u8 } else { tcr };
        let queda = u32::try_from(escalada / cociente.max(1)).map_err(|_| fuera())?;
        if u64::from(queda.abs_diff(baudios)) * 100 > u64::from(baudios) * 3 {
            return Err(fuera());
        }
        Ok((extra, d, queda))
    }

    fn programar(&self, e: &mut Estado, modo: &ModoSerial) -> Result<ModoSerial, Fallo> {
        let (extra, d, queda) = self.divisor(modo.baudios)?;
        let lcr = formato(modo)? | e.lcr & LCR_CORTE;
        if self.tipo.flujo_por_efr() {
            let efr = EFR_MEJORADO | if modo.flujo == Flujo::RtsCts { EFR_RTS | EFR_CTS } else { 0 };
            poner_efr(self.tipo, e.banco.as_ref(), efr);
        }
        e.banco.escribir(LCR, lcr | LCR_DLAB);
        poner_divisor(e.banco.as_ref(), d);
        if self.tipo == Tipo::ExarXr17v35x {
            let alto = e.banco.leer(EXAR_DLD) & 0xf0;
            e.banco.escribir(EXAR_DLD, alto | extra);
        }
        e.banco.escribir(LCR, lcr);
        if self.tipo == Tipo::OxfordPcie {
            icr_poner(e.banco.as_ref(), TCR, extra);
            // Preescalador en 8/8.
            icr_poner(e.banco.as_ref(), CPR, 8);
            icr_poner(e.banco.as_ref(), CKS, 0);
        }
        e.lcr = lcr;
        e.modo = ModoSerial { baudios: queda, ..*modo };
        e.frenado = false;
        e.detenido = false;
        self.poner_mcr(e);
        Ok(e.modo)
    }

    fn encender(&self, e: &mut Estado) {
        let b = e.banco.as_ref();
        if self.tipo.exar() {
            b.escribir(EXAR_DORMIR, 0);
        }
        // Disparo a mitad de cola.
        let mut fcr = FCR_ACTIVAR | FCR_LIMPIAR_ENTRADA | FCR_LIMPIAR_SALIDA | 0x80;
        if self.tipo == Tipo::U16750 {
            b.escribir(LCR, LCR_DLAB);
            fcr |= 0x20;
            b.escribir(FCR, fcr);
        } else {
            if self.tipo.flujo_por_efr() {
                poner_efr(self.tipo, b, EFR_MEJORADO);
            }
            b.escribir(LCR, 0);
            b.escribir(FCR, fcr);
        }
        b.escribir(LCR, e.lcr);
        let _ = b.leer(LSR);
        let _ = b.leer(RBR);
        let _ = b.leer(IIR);
        let _ = b.leer(MSR);
    }

    /// Lo que tenían los registros que la consola del núcleo usa.
    fn guardar(&self, e: &mut Estado) {
        let b = e.banco.as_ref();
        let (ier, lcr, mcr) = (b.leer(IER), b.leer(LCR), b.leer(MCR));
        b.escribir(LCR, lcr | LCR_DLAB);
        let (bajo, alto) = (b.leer(DLL), b.leer(DLM));
        b.escribir(LCR, lcr);
        e.guardado = Some([ier, lcr, mcr, bajo, alto]);
    }

    fn restaurar(&self, e: &mut Estado) {
        let b = e.banco.as_ref();
        if let Some([ier, lcr, mcr, bajo, alto]) = e.guardado.take() {
            b.escribir(LCR, lcr | LCR_DLAB);
            b.escribir(DLL, bajo);
            b.escribir(DLM, alto);
            b.escribir(LCR, lcr);
            b.escribir(MCR, mcr);
            b.escribir(IER, ier);
        }
    }

    /// Antes de dormir: sin interrupciones.
    pub fn dormir(&self) {
        let mut e = self.estado.tomar();
        if e.abierto {
            e.ier = 0;
            e.banco.escribir(IER, 0);
        }
    }

    /// Al despertar, el puerto abierto se vuelve a programar.
    pub fn despertar(&self) -> Result<(), Fallo> {
        let mut e = self.estado.tomar();
        if !e.abierto {
            return Ok(());
        }
        if !existe(e.banco.as_ref()) {
            return Err(Fallo::ausente("la UART no volvió tras despertar"));
        }
        self.encender(&mut e);
        let modo = e.modo;
        e.ier = 0;
        self.programar(&mut e, &modo)?;
        self.mover(&mut e);
        Ok(())
    }
}

impl PuertoSerial for Uart {
    fn abrir(&self) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        if self.consola {
            self.guardar(&mut e);
        }
        e.entrada.clear();
        e.salida.clear();
        e.recibido = Recibido::default();
        e.por_mandar = None;
        e.sordo = false;
        (e.dtr, e.rts) = (true, true);
        if let Some(r) = e.rs485 {
            e.rts = !r.rts_al_enviar;
        }
        e.ier = 0;
        self.encender(&mut e);
        let modo = e.modo;
        self.programar(&mut e, &modo)?;
        e.abierto = true;
        self.mover(&mut e);
        if let Some((avisos, numero)) = &e.despertador {
            let _ = avisos.avisar(*numero, [0; 4]);
        }
        Ok(())
    }

    fn cerrar(&self) {
        if !self.abierta() {
            return;
        }
        let _ = self.esperar_transmisor(Instante::ahora() + Duracion::desde_ms(500));
        let mut e = self.estado.tomar();
        e.abierto = false;
        e.salida.clear();
        e.ier = 0;
        e.banco.escribir(IER, 0);
        e.banco.escribir(MCR, 0);
        self.restaurar(&mut e);
        self.cambio.avisar_todos();
    }

    fn info(&self) -> InfoSerie {
        InfoSerie {
            chip: String::from(self.tipo.nombre()),
            baudios_minimos: (self.base / 65_535).max(1),
            baudios_maximos: self.base,
            rs485: true,
            modos_bits: false,
            eeprom: false,
            pines: 0,
        }
    }

    fn modo(&self) -> ModoSerial {
        self.estado.tomar().modo
    }

    fn fijar_modo(&self, modo: ModoSerial) -> Result<ModoSerial, Fallo> {
        self.vivo()?;
        if !self.abierta() {
            let (_, _, queda) = self.divisor(modo.baudios)?;
            formato(&modo)?;
            let mut e = self.estado.tomar();
            e.modo = ModoSerial { baudios: queda, ..modo };
            return Ok(e.modo);
        }
        // Lo que ya se mandó sale con el modo de antes.
        self.drenar(2_000)?;
        let mut e = self.estado.tomar();
        self.programar(&mut e, &modo)
    }

    fn escribir(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        if datos.is_empty() {
            return Ok(());
        }
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms.max(100)));
        let rs485 = self.estado.tomar().rs485;
        let Some(r) = rs485 else { return self.mandar_todo(datos, fin) };
        self.direccion_bus(true, r);
        espera::pausa_ms(u64::from(r.antes_ms));
        let hecho = self.mandar_todo(datos, fin).and_then(|()| self.esperar_transmisor(fin));
        espera::pausa_ms(u64::from(r.despues_ms));
        // La línea se suelta aunque haya fallado.
        self.direccion_bus(false, r);
        hecho
    }

    fn leer(&self, destino: &mut [u8], plazo_ms: u32) -> Result<usize, Fallo> {
        if destino.is_empty() {
            return Ok(0);
        }
        let fin = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        let mut e = self.estado.tomar();
        loop {
            self.vivo()?;
            if !e.abierto {
                return Err(Fallo::nuevo(Causa::Argumento, "el puerto no está abierto"));
            }
            if !self.con_interrupcion.load(Ordering::Acquire) {
                self.mover(&mut e);
            }
            let n = destino.len().min(e.entrada.len());
            if n > 0 {
                for (d, s) in destino.iter_mut().zip(e.entrada.drain(..n)) {
                    *d = s;
                }
                self.regular(&mut e);
                if e.por_mandar.is_some() {
                    self.mover(&mut e);
                }
                return Ok(n);
            }
            if fin.vencido() {
                return Ok(0);
            }
            e = self.esperar(e, fin);
        }
    }

    fn drenar(&self, plazo_ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        if !self.abierta() {
            return Ok(());
        }
        self.esperar_transmisor(Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms)))
    }

    fn vaciar(&self, entrada: bool, salida: bool) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        let mut fcr = FCR_ACTIVAR | 0x80;
        if entrada {
            e.entrada.clear();
            fcr |= FCR_LIMPIAR_ENTRADA;
        }
        if salida {
            e.salida.clear();
            fcr |= FCR_LIMPIAR_SALIDA;
        }
        if e.abierto {
            e.banco.escribir(FCR, fcr);
            self.regular(&mut e);
        }
        Ok(())
    }

    fn fijar_dtr_rts(&self, dtr: bool, rts: bool) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        (e.dtr, e.rts) = (dtr, rts);
        if e.abierto {
            self.poner_mcr(&e);
        }
        Ok(())
    }

    fn lineas(&self) -> Result<LineasSerie, Fallo> {
        self.vivo()?;
        let msr = self.estado.tomar().banco.leer(MSR);
        Ok(lineas(msr))
    }

    fn corte(&self, ms: u32) -> Result<(), Fallo> {
        self.vivo()?;
        {
            let mut e = self.estado.tomar();
            e.lcr |= LCR_CORTE;
            let lcr = e.lcr;
            e.banco.escribir(LCR, lcr);
        }
        espera::pausa_ms(u64::from(ms.min(MAX_CORTE_MS)));
        let mut e = self.estado.tomar();
        e.lcr &= !LCR_CORTE;
        let lcr = e.lcr;
        e.banco.escribir(LCR, lcr);
        Ok(())
    }

    fn errores(&self) -> ErroresSerie {
        self.estado.tomar().recibido.errores
    }

    /// Con RTS como dirección, manejado por programa.
    fn rs485(&self, modo: Option<Rs485>) -> Result<(), Fallo> {
        self.vivo()?;
        let mut e = self.estado.tomar();
        e.rs485 = modo;
        e.sordo = false;
        e.rts = modo.is_none_or(|r| !r.rts_al_enviar);
        if e.abierto {
            self.poner_mcr(&e);
        }
        Ok(())
    }
}

/// Los puertos de un aparato, para su controlador.
#[derive(Default)]
pub struct Puertos {
    pub lista: Vec<(String, Arc<Uart>)>,
}

impl Puertos {
    /// Atiende la interrupción: cada puerto mira si era suya.
    pub fn atender(&self) {
        // Con línea compartida, se repite hasta que ninguno tenga nada.
        for _ in 0..4 {
            let mut alguno = false;
            for (_, p) in &self.lista {
                alguno |= p.atender();
            }
            if !alguno {
                break;
            }
        }
    }

    pub fn sondear(&self) {
        for (_, p) in &self.lista {
            p.sondear();
        }
    }

    pub fn alguno_abierto(&self) -> bool {
        self.lista.iter().any(|(_, p)| p.abierta())
    }

    pub fn describir(&self) -> String {
        let mut t = String::new();
        for (lugar, p) in &self.lista {
            let m = p.modo();
            let e = p.errores();
            t.push_str(&format!(
                "\n  puerto serie {}: {}; {}; {} baudios, {} bits; errores {} de trama, {} de paridad, {} perdidos",
                lugar,
                p.tipo().nombre(),
                if p.abierta() { "abierto" } else { "cerrado" },
                m.baudios,
                m.bits,
                e.trama,
                e.paridad,
                e.desborde,
            ));
        }
        t
    }
}
