//! La pantalla de fallo del núcleo (I-014, parte A; D-035).
//!
//! Son 24 bloques que se imprimen en orden de utilidad: primero lo que explica
//! el fallo (qué pasó, dónde, quién) y al final lo que ayuda a investigar. Los
//! cuatro primeros no imprimen: detienen las demás CPU, toman la consola y el
//! registro y limpian la pantalla.
//!
//! `Salida` reparte cada línea: a la pantalla mientras quepa en el presupuesto
//! de filas (dejando dos filas de reserva para el pie) y, cuando no cabe, solo
//! al puerto serie. Así lo que importa queda a la vista y nada se pierde: el
//! serie siempre lo recibe todo. Cada bloque puede además fijar un tope de
//! líneas en pantalla para no gastar el presupuesto de los que vienen después.
//!
//! Nada aquí usa memoria dinámica ni toma candados que otra CPU pudiera tener;
//! todo estado de la impresión está en atómicos para poder reanudar en el
//! bloque siguiente si un bloque falla (ver `fallos::reentrada`).

use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::buffer::Buf;
use super::machine_check;
use super::pila::{self, Inicio, Motivo, Paso};
use super::{Contexto, Datos, Instantanea, Origen, Tipo};
use super::{contaminacion, region, serie_cruda, simbolos, texto};
use crate::cpu::registros::{self, msr};
use crate::cpu::{ipi, percpu};
use crate::memoria::fisica::{self, EstadoMarco};

/// Filas de la barra de mediciones, que no son de texto.
const FILAS_BARRA: usize = crate::consola::FILAS_BARRA;
/// Filas de la pantalla que se guardan para el pie.
const FILAS_RESERVA: usize = 2;
/// Líneas de la cadena de llamadas que se muestran en pantalla.
const TOPE_CADENA: usize = 24;
/// Palabras de pila que se muestran.
const PALABRAS_PILA: usize = 16;
/// Marcos que se recorren al mostrar la cadena de otra CPU.
const MARCOS_OTRAS: usize = 4;
/// Líneas del registro que se muestran.
const LINEAS_REGISTRO: usize = 12;
/// Eventos de traza que se muestran.
const EVENTOS_TRAZA: usize = 8;

// --- Estado de la impresión -----------------------------------------------------------

static HAY_PANTALLA: AtomicBool = AtomicBool::new(false);
static COLUMNAS: AtomicUsize = AtomicUsize::new(0);
static FILAS: AtomicUsize = AtomicUsize::new(0);
/// Filas de texto ya gastadas en pantalla.
static FILAS_USADAS: AtomicUsize = AtomicUsize::new(0);
/// Líneas que solo fueron al puerto serie.
static SOLO_SERIE: AtomicUsize = AtomicUsize::new(0);
/// CPU detenidas por la parada del bloque 0, y las que no respondieron.
static CPUS_QUE_QUEDAN: AtomicUsize = AtomicUsize::new(0);

/// Escritor de la pantalla de fallo: reparte cada línea entre la pantalla y el serie.
pub struct Salida {
    linea: Buf<512>,
    columna: usize,
    abierta: bool,
    a_pantalla: bool,
    en_escape: bool,
    reserva: bool,
    tope: usize,
}

impl Salida {
    pub fn nueva() -> Salida {
        Salida {
            linea: Buf::nuevo(),
            columna: 0,
            abierta: false,
            a_pantalla: false,
            en_escape: false,
            reserva: false,
            tope: usize::MAX,
        }
    }

    /// Filas de texto que se pueden gastar ahora.
    fn presupuesto(&self) -> usize {
        let texto = FILAS.load(Ordering::Relaxed).saturating_sub(FILAS_BARRA);
        // Una fila menos: una línea que termina en la última fila haría subir la pantalla.
        let libres = texto.saturating_sub(1);
        if self.reserva { libres } else { libres.saturating_sub(FILAS_RESERVA) }
    }

    /// Empieza un bloque con a lo más `tope` líneas en pantalla (el resto va al serie).
    fn bloque(&mut self, tope: usize) {
        self.vaciar();
        self.tope = tope;
    }

    /// Permite usar las filas de reserva (para el pie).
    fn usar_reserva(&mut self) {
        self.vaciar();
        self.reserva = true;
        self.tope = usize::MAX;
    }

    fn enviar(&self, texto: &str) {
        if self.a_pantalla || !HAY_PANTALLA.load(Ordering::Relaxed) {
            // Sin pantalla la consola solo escribe al serie, con la misma ruta.
            crate::consola::escribir(texto);
        } else {
            serie_cruda::escribir(texto);
        }
    }

    fn empujar_linea(&mut self, terminada: bool) {
        if self.linea.largo() == 0 && !terminada {
            return;
        }
        let texto = self.linea.texto();
        self.enviar(texto);
        self.linea.limpiar();
        if terminada {
            if self.a_pantalla {
                let columnas = COLUMNAS.load(Ordering::Relaxed).max(1);
                let filas = self.columna.div_ceil(columnas).max(1);
                FILAS_USADAS.fetch_add(filas, Ordering::Relaxed);
                self.tope = self.tope.saturating_sub(1);
            } else {
                SOLO_SERIE.fetch_add(1, Ordering::Relaxed);
            }
            self.columna = 0;
            self.abierta = false;
            self.en_escape = false;
        }
    }

    /// Envía lo que quedó sin terminar.
    pub fn vaciar(&mut self) {
        self.empujar_linea(false);
    }

    fn empezar_linea(&mut self) {
        self.abierta = true;
        let pantalla = HAY_PANTALLA.load(Ordering::Relaxed);
        self.a_pantalla = pantalla && self.tope > 0 && FILAS_USADAS.load(Ordering::Relaxed) < self.presupuesto();
    }
}

impl Write for Salida {
    fn write_str(&mut self, cadena: &str) -> fmt::Result {
        for caracter in cadena.chars() {
            if !self.abierta {
                self.empezar_linea();
            }
            if self.linea.largo() + 8 > 512 {
                self.empujar_linea(false);
            }
            let _ = self.linea.write_char(caracter);
            if self.en_escape {
                if caracter.is_ascii_alphabetic() {
                    self.en_escape = false;
                }
            } else if caracter == '\x1b' {
                self.en_escape = true;
            } else if caracter == '\n' {
                self.empujar_linea(true);
            } else {
                self.columna += 1;
            }
        }
        Ok(())
    }
}

// --- Bloques --------------------------------------------------------------------------

type Bloque = fn(&Datos, &mut Salida) -> fmt::Result;

/// Los bloques en orden, con su nombre para el aviso de bloque fallido.
pub const BLOQUES: [(&str, Bloque); 25] = [
    ("parar las demás CPU", parar_cpus),
    ("tomar consola y registro", tomar_consola),
    ("registrar la causa", registrar_causa),
    ("limpiar la pantalla", limpiar_pantalla),
    ("título", titulo),
    ("qué pasó", que_paso),
    ("código de error", codigo_de_error),
    ("dirección del fallo", direccion_del_fallo),
    ("dónde", donde),
    ("quién", quien),
    ("cadena de llamadas", cadena),
    ("registros", registros_cpu),
    ("bytes en rip", bytes_en_rip),
    ("pila", pila_contenido),
    ("candados", candados),
    ("otras CPU", otras_cpus),
    ("memoria", memoria),
    ("tiempo", tiempo),
    ("contaminación", contaminacion_previa),
    ("depurador", depurador),
    ("trazas", trazas),
    ("registro", registro),
    ("hilos", hilos),
    ("volcado", volcado),
    ("pie", pie),
];

/// Avisa en pantalla que un bloque falló y se siguió con el siguiente.
pub fn avisar_bloque_fallido(_: &Datos, s: &mut Salida, bloque: usize) -> fmt::Result {
    // SEGURIDAD: esta es la CPU dueña y `ANIDADO` solo se escribe en un fallo
    // anidado, que no está en curso mientras se imprime.
    let anidado = unsafe { super::ANIDADO.leer() };
    let nombre = BLOQUES.get(bloque).map_or("?", |b| b.0);
    s.bloque(2);
    writeln!(
        s,
        "\x1b[91m[el bloque «{}» (n.º {}) falló al imprimirse y se omitió: {}]\x1b[97m",
        nombre,
        bloque,
        anidado.texto()
    )
}

const ROJO: &str = "\x1b[91m";
const NORMAL: &str = "\x1b[97m";

fn parar_cpus(_: &Datos, _: &mut Salida) -> fmt::Result {
    CPUS_QUE_QUEDAN.store(ipi::parar_las_demas(), Ordering::Relaxed);
    Ok(())
}

fn tomar_consola(_: &Datos, _: &mut Salida) -> fmt::Result {
    crate::consola::modo_panico();
    crate::registro::modo_panico();
    Ok(())
}

fn registrar_causa(d: &Datos, _: &mut Salida) -> fmt::Result {
    let mut causa: Buf<256> = Buf::nuevo();
    escribir_causa_corta(d, &mut causa)?;
    crate::error!("FALLO DEL NÚCLEO en la CPU {}: {}", d.contexto.cpu, causa.texto());
    Ok(())
}

fn limpiar_pantalla(_: &Datos, _: &mut Salida) -> fmt::Result {
    let dimensiones = crate::consola::dimensiones();
    if let Some((columnas, filas)) = dimensiones {
        COLUMNAS.store(columnas, Ordering::Relaxed);
        FILAS.store(filas, Ordering::Relaxed);
        HAY_PANTALLA.store(true, Ordering::Relaxed);
        FILAS_USADAS.store(0, Ordering::Relaxed);
        crate::consola::limpiar_para_panico();
    } else {
        HAY_PANTALLA.store(false, Ordering::Relaxed);
    }
    serie_cruda::habilitar(crate::consola::serie_activa());
    Ok(())
}

fn titulo(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(2);
    writeln!(s, "{ROJO}NUVAROK {} — EL NÚCLEO SE DETUVO POR UN FALLO{NORMAL}", env!("CARGO_PKG_VERSION"))
}

/// Causa en una línea, para el registro.
fn escribir_causa_corta(d: &Datos, w: &mut dyn Write) -> fmt::Result {
    match d.tipo {
        Tipo::Marco => {
            let info = texto::excepcion(d.contexto.marco.vector);
            write!(w, "{} {} en rip {:#x}", info.sigla, info.nombre, d.contexto.marco.rip)?;
            if !d.mensaje.texto().is_empty() {
                write!(w, " ({})", d.mensaje.texto())?;
            }
            Ok(())
        }
        Tipo::Panico => {
            write!(w, "pánico: {}", d.mensaje.texto())?;
            if d.archivo.largo() > 0 {
                write!(w, " en {}:{}:{}", d.archivo.texto(), d.linea, d.columna)?;
            }
            Ok(())
        }
        Tipo::Bloqueo { direccion, duena } => {
            write!(w, "candado bloqueado en {direccion:#x}")?;
            if duena == u32::MAX { Ok(()) } else { write!(w, ", dueño: CPU {duena}") }
        }
        Tipo::Vigilante { cpu_trabada, segundos, .. } => {
            write!(w, "la CPU {cpu_trabada} lleva {segundos} s sin avanzar")
        }
        Tipo::MachineCheck => write!(w, "machine check fatal: {}", d.mensaje.texto()),
        Tipo::Proteccion => write!(w, "protección del núcleo violada: {}", d.mensaje.texto()),
    }
}

fn que_paso(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(8);
    writeln!(s, "{ROJO}QUÉ PASÓ{NORMAL}")?;
    match d.tipo {
        Tipo::Marco => {
            let info = texto::excepcion(d.contexto.marco.vector);
            writeln!(s, "  {} · {} (vector {})", info.sigla, info.nombre, d.contexto.marco.vector)?;
            writeln!(s, "  {}", info.explicacion)?;
            if !d.mensaje.texto().is_empty() {
                writeln!(s, "  {}", d.mensaje.texto())?;
            }
        }
        Tipo::Panico => {
            writeln!(s, "  pánico del núcleo: {}", d.mensaje.texto())?;
            if d.archivo.largo() > 0 {
                writeln!(s, "  en {}:{}:{}", d.archivo.texto(), d.linea, d.columna)?;
            }
            writeln!(s, "  una comprobación interna falló o el código llegó a un caso que no debía ocurrir")?;
        }
        Tipo::Bloqueo { direccion, duena } => {
            writeln!(s, "  un candado no se obtuvo en 5 s o esta CPU lo pidió dos veces")?;
            write!(s, "  candado en {direccion:#018x}: ")?;
            region::describir(s, direccion as u64)?;
            writeln!(s)?;
            if duena == u32::MAX {
                writeln!(s, "  dueña: no se sabe (se tomó antes de preparar la CPU)")?;
            } else {
                writeln!(s, "  dueña: CPU {duena}{}", if duena as usize == d.contexto.cpu { " (esta misma: lo pidió dos veces)" } else { "" })?;
            }
        }
        Tipo::Vigilante { cpu_trabada, detector, segundos } => {
            writeln!(s, "  la CPU {cpu_trabada} no dio señales de vida en {segundos} s (la detectó la CPU {detector})")?;
            writeln!(s, "  está en un bucle con las interrupciones apagadas o esperando algo que nunca llega")?;
            writeln!(s, "  lo que sigue es el estado de esa CPU en el momento de la NMI del vigilante")?;
        }
        Tipo::MachineCheck => {
            machine_check::escribir_detalle(s)?;
        }
        Tipo::Proteccion => {
            writeln!(s, "  protección del núcleo violada: {}", d.mensaje.texto())?;
            writeln!(
                s,
                "  una escritura fuera de lugar pisó memoria de una pila del núcleo; el núcleo se detiene antes de usar lo pisado"
            )?;
        }
    }
    Ok(())
}

fn tiene_codigo(d: &Datos) -> bool {
    matches!(d.tipo, Tipo::Marco | Tipo::MachineCheck)
        && d.contexto.origen == Origen::Excepcion
        && texto::excepcion(d.contexto.marco.vector).con_codigo
}

fn codigo_de_error(d: &Datos, s: &mut Salida) -> fmt::Result {
    if !tiene_codigo(d) {
        return Ok(());
    }
    s.bloque(4);
    let marco = &d.contexto.marco;
    write!(s, "{ROJO}CÓDIGO DE ERROR{NORMAL} {:#x}: ", marco.codigo_error)?;
    match marco.vector {
        14 => texto::escribir_codigo_pf(s, marco.codigo_error)?,
        21 => texto::escribir_codigo_cp(s, marco.codigo_error)?,
        10..=13 => texto::escribir_codigo_selector(s, marco.codigo_error)?,
        _ => {}
    }
    writeln!(s)?;
    if marco.vector == 14 {
        if let Some(explicacion) = texto::interpretar_fallo_pagina(marco.codigo_error, d.contexto.cr2, marco.cs & 3 == 3) {
            writeln!(s, "  {explicacion}")?;
        }
    }
    Ok(())
}

fn direccion_del_fallo(d: &Datos, s: &mut Salida) -> fmt::Result {
    if !(matches!(d.tipo, Tipo::Marco) && d.contexto.marco.vector == 14) {
        return Ok(());
    }
    s.bloque(3);
    write!(s, "{ROJO}DIRECCIÓN (CR2){NORMAL} {:#018x}: ", d.contexto.cr2)?;
    region::describir(s, d.contexto.cr2)?;
    writeln!(s)
}

/// Primer marco de la cadena que no es del propio camino de fallos.
fn primer_marco_util(c: &Contexto) -> u64 {
    if c.origen == Origen::Excepcion {
        return c.marco.rip;
    }
    let inicio = Inicio { rip: c.marco.rip, rsp: c.marco.rsp, rbp: c.marco.rbp, cpu: c.cpu };
    let mut elegido = 0u64;
    let mut quedan_internos = true;
    let hay_simbolos = simbolos::disponible();
    let mut saltados = 0usize;
    pila::recorrer(&inicio, 24, &mut |paso| {
        if let Paso::Marco { rip, .. } = paso {
            if elegido != 0 {
                return;
            }
            let interno = if hay_simbolos { simbolos::es_interno(rip) } else { saltados < 2 };
            saltados += 1;
            if quedan_internos && interno {
                return;
            }
            quedan_internos = false;
            elegido = rip;
        }
    });
    if elegido == 0 { c.marco.rip } else { elegido }
}

fn donde(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(4);
    let rip = primer_marco_util(&d.contexto);
    write!(s, "{ROJO}DÓNDE{NORMAL} ")?;
    if d.contexto.origen == Origen::Captura {
        write!(s, "(la función que provocó el fallo) ")?;
    }
    write!(s, "{rip:#018x}  ")?;
    simbolos::escribir_simbolo(s, rip)?;
    writeln!(s)?;
    write!(s, "  región: ")?;
    region::describir(s, rip)?;
    writeln!(s)?;
    if !simbolos::disponible() {
        writeln!(s, "  (sin tabla de símbolos: solo direcciones)")?;
    }
    Ok(())
}

fn quien(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(5);
    let cpu = d.contexto.cpu;
    write!(s, "{ROJO}QUIÉN{NORMAL} CPU {cpu}")?;
    if let Some(datos) = percpu::de(cpu) {
        write!(s, " (APIC {})", datos.id_apic())?;
        write!(s, ", anidamiento de interrupciones {}", datos.anidamiento())?;
    }
    writeln!(s, " de {} en línea", percpu::cantidad())?;
    if percpu::id_para_candado() == u32::MAX {
        return writeln!(s, "  (la CPU todavía no está preparada: arranque temprano)");
    }
    match crate::tareas::hilo_actual_opcional() {
        Some(hilo) => {
            let proceso = hilo.proceso();
            writeln!(s, "  hilo {} «{}» del proceso {} «{}»", hilo.id(), hilo.nombre(), proceso.id(), proceso.nombre())
        }
        None => writeln!(s, "  ningún hilo: el núcleo estaba arrancando o en el código inactivo de la CPU"),
    }
}

fn cadena(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(TOPE_CADENA + 2);
    let c = &d.contexto;
    writeln!(s, "{ROJO}CADENA DE LLAMADAS{NORMAL} (por rbp; la más reciente primero)")?;
    escribir_cadena(s, &Inicio { rip: c.marco.rip, rsp: c.marco.rsp, rbp: c.marco.rbp, cpu: c.cpu }, pila::PROFUNDIDAD_MAXIMA, c.origen == Origen::Captura)
}

/// Escribe la cadena de llamadas desde `inicio`. Con `saltar_internos` omite los marcos
/// iniciales del propio camino de fallos.
pub(super) fn escribir_cadena(w: &mut dyn Write, inicio: &Inicio, maximo: usize, saltar_internos: bool) -> fmt::Result {
    let hay_simbolos = simbolos::disponible();
    let mut internos = saltar_internos;
    let mut visibles = 0usize;
    let mut resultado: fmt::Result = Ok(());
    pila::recorrer(inicio, maximo, &mut |paso| {
        if resultado.is_err() {
            return;
        }
        resultado = match paso {
            Paso::Marco { rip, .. } => {
                if internos && hay_simbolos && simbolos::es_interno(rip) {
                    return;
                }
                internos = false;
                let numero = visibles;
                visibles += 1;
                (|| {
                    write!(w, "  #{numero:<2} {rip:#018x}  ")?;
                    simbolos::escribir_simbolo(w, rip)?;
                    w.write_str("\n")
                })()
            }
            Paso::Interrupcion { vector } => {
                let info = texto::excepcion(vector);
                writeln!(w, "  -- se interrumpió aquí: {} ({}) --", info.sigla, info.nombre)
            }
            Paso::CambioPila { de, a } => writeln!(w, "  -- cambia de pila: {} → {} --", de.nombre(), a.nombre()),
            Paso::Fin(motivo) => escribir_motivo(w, motivo),
        };
    });
    resultado
}

fn escribir_motivo(w: &mut dyn Write, motivo: Motivo) -> fmt::Result {
    match motivo {
        Motivo::FinDeCadena => writeln!(w, "  fin de la cadena"),
        Motivo::FueraDeLasPilas(rbp) => writeln!(w, "  la cadena se corta: rbp {rbp:#x} no está en ninguna pila conocida"),
        Motivo::Desalineado(rbp) => writeln!(w, "  la cadena se corta: rbp {rbp:#x} no está alineado"),
        Motivo::SeSaleDeLaPila(rbp) => writeln!(w, "  la cadena se corta: el marco en {rbp:#x} no cabe en su pila"),
        Motivo::NoCrece { anterior, rbp } => {
            writeln!(w, "  la cadena se corta: el marco {rbp:#x} no está más arriba que {anterior:#x} (pila dañada)")
        }
        Motivo::NoLegible(rbp) => writeln!(w, "  la cadena se corta: {rbp:#x} no se puede leer"),
        Motivo::RetornoFueraDelTexto(dir) => writeln!(w, "  la cadena se corta: el retorno {dir:#x} no es código del núcleo"),
        Motivo::ProfundidadMaxima => writeln!(w, "  la cadena sigue (se muestran {} marcos)", pila::PROFUNDIDAD_MAXIMA),
        Motivo::DesdeUsuario => writeln!(w, "  la interrupción vino de modo usuario: aquí termina la cadena del núcleo"),
    }
}

macro_rules! leer_segmento {
    ($nombre:literal) => {{
        let valor: u16;
        // SEGURIDAD: leer un registro de segmento no tiene efectos ni toca memoria.
        unsafe { asm!(concat!("mov {0:x}, ", $nombre), out(reg) valor, options(nomem, nostack, preserves_flags)) };
        u64::from(valor)
    }};
}

fn registros_cpu(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(16);
    let c = &d.contexto;
    let m = &c.marco;
    writeln!(s, "{ROJO}REGISTROS{NORMAL}")?;
    if c.origen == Origen::Excepcion {
        writeln!(s, "  rax={:#018x} rbx={:#018x} rcx={:#018x} rdx={:#018x}", m.rax, m.rbx, m.rcx, m.rdx)?;
        writeln!(s, "  rsi={:#018x} rdi={:#018x} rbp={:#018x} rsp={:#018x}", m.rsi, m.rdi, m.rbp, m.rsp)?;
        writeln!(s, "  r8 ={:#018x} r9 ={:#018x} r10={:#018x} r11={:#018x}", m.r8, m.r9, m.r10, m.r11)?;
        writeln!(s, "  r12={:#018x} r13={:#018x} r14={:#018x} r15={:#018x}", m.r12, m.r13, m.r14, m.r15)?;
    } else {
        writeln!(s, "  rsp={:#018x} rbp={:#018x} (un pánico no guarda los demás registros)", m.rsp, m.rbp)?;
    }
    write!(s, "  rip={:#018x} rflags=", m.rip)?;
    texto::escribir_rflags(s, m.rflags)?;
    writeln!(s)?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "cs", m.cs)?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "ss", m.ss)?;
    writeln!(s)?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "ds", leer_segmento!("ds"))?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "es", leer_segmento!("es"))?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "fs", leer_segmento!("fs"))?;
    write!(s, "  ")?;
    texto::escribir_selector(s, "gs", leer_segmento!("gs"))?;
    writeln!(s)?;
    writeln!(
        s,
        "  fs_base={:#x} gs_base={:#x} kernel_gs_base={:#x}",
        registros::leer_msr(msr::FS_BASE),
        registros::leer_msr(msr::GS_BASE),
        registros::leer_msr(msr::KERNEL_GS_BASE)
    )?;
    let cr0 = registros::leer_cr0();
    let cr4 = registros::leer_cr4();
    let efer = registros::leer_msr(msr::EFER);
    write!(s, "  cr0={cr0:#x} ")?;
    texto::escribir_cr0(s, cr0)?;
    writeln!(s)?;
    writeln!(s, "  cr2={:#018x} cr3={:#018x} cr8={:#x}", registros::leer_cr2(), registros::leer_cr3(), registros::leer_cr8())?;
    write!(s, "  cr4={cr4:#x} ")?;
    texto::escribir_cr4(s, cr4)?;
    writeln!(s)?;
    write!(s, "  efer={efer:#x} ")?;
    texto::escribir_efer(s, efer)?;
    writeln!(s)?;
    let (encendida, ssp, s_cet, pl0) = crate::cpu::pila_sombra::estado_cpu();
    if crate::cpu::pila_sombra::nucleo_elegida() {
        writeln!(
            s,
            "  pila sombra del núcleo {} · ssp={:#018x} s_cet={:#x} pl0_ssp={:#018x} (la del momento del fallo, no la del marco)",
            if encendida { "encendida" } else { "apagada" },
            ssp,
            s_cet,
            pl0
        )?;
    }
    Ok(())
}

fn bytes_en_rip(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(3);
    let rip = d.contexto.marco.rip;
    write!(s, "{ROJO}BYTES EN RIP{NORMAL}")?;
    let mut despues = [0u8; 16];
    let leidos = region::leer_nucleo(rip, &mut despues);
    if leidos == 0 {
        return writeln!(s, " (rip no está en memoria legible del núcleo)");
    }
    let mut antes = [0u8; 8];
    let hay_antes = region::leer_nucleo(rip.wrapping_sub(8), &mut antes) == antes.len();
    write!(s, " (8 antes, {{el primero}} y 15 después):\n  ")?;
    if hay_antes {
        for byte in antes {
            write!(s, "{byte:02x} ")?;
        }
    }
    write!(s, "{{{:02x}}}", despues[0])?;
    for byte in &despues[1..leidos] {
        write!(s, " {byte:02x}")?;
    }
    writeln!(s)
}

fn pila_contenido(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(PALABRAS_PILA + 2);
    let rsp = d.contexto.marco.rsp;
    writeln!(s, "{ROJO}PILA{NORMAL} desde rsp={rsp:#018x}")?;
    for indice in 0..PALABRAS_PILA as u64 {
        let direccion = rsp.wrapping_add(indice * 8);
        let Some(valor) = region::leer_u64(direccion) else {
            writeln!(s, "  +{:#05x}: (no legible)", indice * 8)?;
            break;
        };
        write!(s, "  +{:#05x}: {valor:#018x}", indice * 8)?;
        if region::es_texto(valor) {
            write!(s, "  ")?;
            simbolos::escribir_simbolo(s, valor)?;
        }
        writeln!(s)?;
    }
    Ok(())
}

fn candados(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(3);
    write!(s, "{ROJO}CANDADOS{NORMAL} ")?;
    match d.tipo {
        Tipo::Bloqueo { direccion, duena } => {
            write!(s, "el que falló está en {direccion:#x}, ")?;
            if duena == u32::MAX {
                writeln!(s, "dueña desconocida")
            } else {
                writeln!(s, "dueña: CPU {duena}")
            }
        }
        _ => writeln!(s, "no se lleva registro de los candados que tiene cada CPU; solo se conoce el que se agota"),
    }
}

fn describir_instantanea(w: &mut dyn Write, cpu: usize, i: &Instantanea) -> fmt::Result {
    let valida = i.valida.load(Ordering::Acquire);
    write!(w, "  CPU {cpu}: ")?;
    let en_linea = percpu::de(cpu).is_some_and(|datos| datos.en_linea());
    if !valida {
        return writeln!(w, "sin instantánea ({})", if en_linea { "sigue en línea: no obedeció la parada" } else { "detenida antes de guardar su estado" });
    }
    let razon = match i.razon.load(Ordering::Relaxed) {
        1 => "detenida por la IPI de parada",
        2 => "detenida por la NMI de parada",
        3 => "falló a la vez que la CPU dueña",
        _ => "detenida",
    };
    let rip = i.rip.load(Ordering::Relaxed);
    let rsp = i.rsp.load(Ordering::Relaxed);
    let rbp = i.rbp.load(Ordering::Relaxed);
    write!(w, "{razon}{}\n    rip={rip:#018x}  ", if en_linea { " (todavía en línea)" } else { "" })?;
    simbolos::escribir_simbolo(w, rip)?;
    writeln!(w, "\n    rsp={rsp:#018x} rbp={rbp:#018x} rflags={:#x}", i.rflags.load(Ordering::Relaxed))?;
    let inicio = Inicio { rip, rsp, rbp, cpu };
    let mut resultado: fmt::Result = Ok(());
    pila::recorrer(&inicio, MARCOS_OTRAS + 1, &mut |paso| {
        if resultado.is_err() {
            return;
        }
        if let Paso::Marco { indice, rip } = paso {
            if indice == 0 {
                return;
            }
            resultado = (|| {
                write!(w, "      desde {rip:#018x}  ")?;
                simbolos::escribir_simbolo(w, rip)?;
                w.write_str("\n")
            })();
        }
    });
    resultado
}

fn otras_cpus(d: &Datos, s: &mut Salida) -> fmt::Result {
    let total = percpu::cantidad();
    if total <= 1 {
        return Ok(());
    }
    s.bloque(2 + 6 * (total - 1).min(4));
    writeln!(s, "{ROJO}OTRAS CPU{NORMAL} ({} no respondieron a la parada)", CPUS_QUE_QUEDAN.load(Ordering::Relaxed))?;
    for cpu in 0..total {
        if cpu == d.contexto.cpu {
            continue;
        }
        describir_instantanea(s, cpu, &super::INSTANTANEAS.0[cpu])?;
    }
    Ok(())
}

fn memoria(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(4);
    let e = fisica::estadisticas();
    let mib = |paginas: u64| paginas * 4 / 1024;
    let estado = |x: EstadoMarco| e.por_estado[x as usize];
    writeln!(s, "{ROJO}MEMORIA{NORMAL} libre {} MiB de {} MiB · reserva de emergencia {} páginas", mib(e.paginas_libres), mib(e.paginas_totales), e.paginas_emergencia)?;
    writeln!(
        s,
        "  núcleo {} · montón {} · tablas {} · objetos {} · fijada {} · retenida {} · arranque {} (MiB)",
        mib(estado(EstadoMarco::Nucleo)),
        mib(estado(EstadoMarco::Monton)),
        mib(estado(EstadoMarco::TablasPaginas)),
        mib(estado(EstadoMarco::ObjetoMemoria)),
        mib(estado(EstadoMarco::Fijada)),
        mib(estado(EstadoMarco::Retenida)),
        mib(estado(EstadoMarco::Arranque))
    )
}

fn tiempo(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(3);
    let ns = d.contexto.instante_ns.max(0) as u64;
    writeln!(
        s,
        "{ROJO}TIEMPO{NORMAL} encendido {}.{:03} s · TSC {} · frecuencia del TSC {} MHz",
        ns / 1_000_000_000,
        (ns / 1_000_000) % 1000,
        d.contexto.tsc,
        crate::reloj::frecuencia_tsc() / 1_000_000
    )
}

fn contaminacion_previa(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(4);
    let banderas = super::CONTAMINACION.load(Ordering::Relaxed);
    write!(s, "{ROJO}ANTES DE ESTE FALLO{NORMAL} ")?;
    if banderas == 0 {
        return writeln!(s, "no se registró nada previo que lo explique");
    }
    writeln!(s)?;
    let tabla = [
        (contaminacion::MACHINE_CHECK_ANTERIOR, "hubo errores de hardware (machine check) corregidos o recuperados"),
        (contaminacion::NMI_DESCONOCIDA, "llegaron NMI sin causa conocida"),
        (contaminacion::NMI_DE_HARDWARE, "una NMI informó error de memoria o de bus (puerto 0x61)"),
        (contaminacion::FALLO_DE_PROGRAMA, "un programa falló y fue terminado"),
    ];
    for (bit, texto) in tabla {
        if banderas & bit != 0 {
            writeln!(s, "  - {texto}")?;
        }
    }
    Ok(())
}

/// Si había un transporte del depurador en modo usuario, dice que quedó
/// caído y que el depurador vuelve al puerto serie.
fn depurador(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(2);
    crate::depurador::escribir_caida(s)
}

fn trazas(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(EVENTOS_TRAZA + 2);
    writeln!(s, "{ROJO}ÚLTIMAS TRAZAS{NORMAL} de la CPU {}", d.contexto.cpu)?;
    crate::medicion::traza::volcar_cpu(d.contexto.cpu, EVENTOS_TRAZA, s)
}

fn registro(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(LINEAS_REGISTRO + 2);
    writeln!(s, "{ROJO}ÚLTIMAS LÍNEAS DEL REGISTRO{NORMAL}")?;
    crate::registro::ultimas_lineas(LINEAS_REGISTRO, s)
}

/// Lugares de cada hilo que se anotan.
const LUGARES: usize = 14;

/// Deja en el registro qué espera cada hilo que no corre: sus llamadas en el núcleo y en
/// el programa. Son demasiados para la pantalla.
fn hilos(_: &Datos, s: &mut Salida) -> fmt::Result {
    let mut cuantos = 0u32;
    crate::tareas::para_cada_hilo_en_fallo(|h| {
        let (estado, cpu, rsp, _) = h.datos_volcado();
        let mut donde: Buf<420> = Buf::nuevo();
        // `contexto::cambiar` deja seis registros, las banderas y a dónde vuelve.
        let palabra = |d: u64| {
            let mut b = [0u8; 8];
            (super::leer_memoria_nucleo(d, &mut b) == 8).then(|| u64::from_le_bytes(b))
        };
        let (mut rbp, mut minimo) = (palabra(rsp.wrapping_add(40)).unwrap_or(0), rsp);
        for _ in 0..LUGARES {
            if rbp & 7 != 0 || rbp < minimo {
                break;
            }
            let (Some(siguiente), Some(retorno)) = (palabra(rbp), palabra(rbp.wrapping_add(8))) else { break };
            if !super::es_texto_nucleo(retorno) {
                break;
            }
            let _ = write!(donde, " N{:x}", retorno);
            minimo = rbp.wrapping_add(16);
            rbp = siguiente;
        }
        let base = h.proceso().simbolos().try_lock().and_then(|s| s.as_ref().map(|s| s.base)).unwrap_or(0);
        crate::medicion::muestreo::cadena_de_programa(h, LUGARES, &mut |d| {
            let _ = write!(donde, " P{:x}", d.wrapping_sub(base));
        });
        crate::depurar!("hilo {} «{}» de {} «{}» estado {} cpu {}:{}", h.id(), h.nombre(), h.proceso().id(), h.proceso().nombre(), estado, cpu, donde.texto());
        cuantos += 1;
    });
    s.bloque(1);
    writeln!(s, "{ROJO}HILOS{NORMAL} {} con lo que espera cada uno, en el registro", cuantos)
}

/// Guarda el volcado de memoria en la región persistente y dice cómo salió.
fn volcado(d: &Datos, s: &mut Salida) -> fmt::Result {
    s.bloque(2);
    let mut causa: Buf<256> = Buf::nuevo();
    escribir_causa_corta(d, &mut causa)?;
    match super::volcado::guardar_en_fallo(d, causa.texto()) {
        Some(bytes) => writeln!(
            s,
            "{ROJO}VOLCADO{NORMAL} {} bytes guardados en la región persistente: el próximo arranque se los entrega a inicio",
            bytes
        ),
        None => writeln!(s, "{ROJO}VOLCADO{NORMAL} no hay región persistente para el volcado (el cargador no la reservó)"),
    }
}

fn pie(_: &Datos, s: &mut Salida) -> fmt::Result {
    s.usar_reserva();
    let omitidas = SOLO_SERIE.load(Ordering::Relaxed);
    if omitidas > 0 {
        writeln!(s, "{ROJO}{omitidas} líneas más van solo por el puerto serie (115200 8N1).{NORMAL}")?;
    }
    write!(s, "{ROJO}El sistema quedó detenido para que se pueda leer esto. Apague con el botón del equipo.{NORMAL}")
}
