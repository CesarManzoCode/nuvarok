//! IOAPIC: enrutado de las interrupciones externas (GSI) a un APIC local.
//!
//! `iniciar` apaga el PIC 8259 heredado (si la MADT dice que existe), mapea
//! todos los IOAPIC de la MADT sin caché, lee su versión y su número de
//! entradas y deja todas las líneas enmascaradas. Después `enrutar` programa
//! una línea (siempre la deja enmascarada) y `desenmascarar` la abre.
//!
//! Con remapeo de interrupciones (`fijar_remapeo`) la entrada de una línea no
//! lleva el destino: nombra una entrada de la tabla de la IOMMU, que lo tiene.
//!
//! Las líneas ISA (IRQ 0 a 15) pasan primero por las sobrescrituras de la
//! MADT con `gsi_de_irq_isa`; las de PCI vienen ya como GSI.

use core::ptr::{read_volatile, write_volatile};

use comun::llamadas::{Cache, Error};

use crate::acpi::tablas::mapear;
use crate::acpi::{self, Disparo, Polaridad};
use crate::cpu::registros::{salida_puerto_8, sin_interrupciones};
use crate::sinc::{Candado, Una};

/// Máximo de IOAPIC que se atienden.
const MAX_IOAPIC: usize = 16;

// Registros directos (desplazamientos desde la base).
const DESPLAZ_INDICE: usize = 0x00;
const DESPLAZ_DATO: usize = 0x10;
const DESPLAZ_EOI: usize = 0x40;
/// Bytes de la ventana de registros que se mapean.
const LARGO_VENTANA: usize = 0x100;

// Registros indirectos.
const REG_VERSION: u32 = 0x01;
const REG_REDIRECCION: u32 = 0x10;

// Bits de la entrada de redirección (parte baja).
const BIT_POLARIDAD_BAJA: u32 = 1 << 13;
const BIT_IRR_REMOTO: u32 = 1 << 14;
const BIT_NIVEL: u32 = 1 << 15;
const BIT_MASCARA: u32 = 1 << 16;

/// Desde esta versión el IOAPIC tiene registro de EOI directo.
const VERSION_CON_EOI: u8 = 0x20;
/// GSI por debajo de este valor siguen la convención de ISA cuando no se indica otra.
const LIMITE_GSI_ISA: u32 = 16;

#[derive(Clone, Copy)]
struct IoApic {
    id: u8,
    /// Dirección virtual de la ventana de registros.
    base: usize,
    gsi_base: u32,
    entradas: u32,
    version: u8,
}

impl IoApic {
    const VACIO: IoApic = IoApic {
        id: 0,
        base: 0,
        gsi_base: 0,
        entradas: 0,
        version: 0,
    };

    /// Lee un registro indirecto. Quien llama tiene `ACCESO` tomado.
    fn leer(&self, registro: u32) -> u32 {
        // SEGURIDAD: `base` es una ventana de registros del IOAPIC mapeada sin
        // caché; INDICE y DATO son registros de 32 bits alineados y el par
        // (índice, dato) está protegido por `ACCESO`.
        unsafe {
            write_volatile((self.base + DESPLAZ_INDICE) as *mut u32, registro);
            read_volatile((self.base + DESPLAZ_DATO) as *const u32)
        }
    }

    /// Escribe un registro indirecto. Quien llama tiene `ACCESO` tomado.
    fn escribir(&self, registro: u32, valor: u32) {
        // SEGURIDAD: igual que en `leer`.
        unsafe {
            write_volatile((self.base + DESPLAZ_INDICE) as *mut u32, registro);
            write_volatile((self.base + DESPLAZ_DATO) as *mut u32, valor);
        }
    }

    fn leer_entrada(&self, pin: u32) -> (u32, u32) {
        let bajo = self.leer(REG_REDIRECCION + 2 * pin);
        let alto = self.leer(REG_REDIRECCION + 2 * pin + 1);
        (bajo, alto)
    }

    /// Escribe primero la parte alta (destino) y después la baja, para que la
    /// línea nunca quede abierta con un destino a medias.
    fn escribir_entrada(&self, pin: u32, bajo: u32, alto: u32) {
        self.escribir(REG_REDIRECCION + 2 * pin + 1, alto);
        self.escribir(REG_REDIRECCION + 2 * pin, bajo);
    }
}

struct Tabla {
    cantidad: usize,
    ioapics: [IoApic; MAX_IOAPIC],
}

static TABLA: Una<Tabla> = Una::new();
/// Lo que identifica en su entrada a una línea remapeada; el vector, el
/// disparo, la polaridad y la máscara siguen donde siempre.
#[derive(Clone, Copy, Debug)]
pub struct LineaRemapeada {
    pub bajo: u32,
    pub alto: u32,
}

/// Apunta en la IOMMU una línea: `(ID del IOAPIC, pin, vector, APIC de
/// destino, por nivel)`.
pub type Remapeo = fn(u8, u32, u8, u32, bool) -> Result<LineaRemapeada, Error>;

/// Quién remapea las líneas (`None`: nadie, el destino va en la entrada).
static REMAPEO: Una<Remapeo> = Una::new();
/// Protege los pares (índice, dato) de todos los IOAPIC.
static ACCESO: Candado<()> = Candado::new(());

/// Apaga el PIC 8259: lo remapea a los vectores 0x20..0x2F y enmascara todas
/// sus líneas, para que cualquier interrupción espuria caiga en vectores
/// conocidos y nunca en excepciones.
fn deshabilitar_pic() {
    const MAESTRO_ORDEN: u16 = 0x20;
    const MAESTRO_DATOS: u16 = 0x21;
    const ESCLAVO_ORDEN: u16 = 0xA0;
    const ESCLAVO_DATOS: u16 = 0xA1;
    const PUERTO_ESPERA: u16 = 0x80;

    // SEGURIDAD: 0x80 es el puerto de diagnóstico POST; escribirlo no cambia
    // nada del sistema, solo deja pasar el tiempo de una operación de E/S.
    let esperar = || unsafe { salida_puerto_8(PUERTO_ESPERA, 0) };
    sin_interrupciones(|| {
        // SEGURIDAD: 0x20/0x21 y 0xA0/0xA1 son los puertos del PIC 8259, que
        // solo maneja el núcleo; se escribe la secuencia de inicio que define
        // el 8259 (ICW1 a ICW4) y después las máscaras, con las interrupciones
        // apagadas para que nada lo use a medio programar.
        unsafe {
            // ICW1: inicialización con ICW4.
            salida_puerto_8(MAESTRO_ORDEN, 0x11);
            esperar();
            salida_puerto_8(ESCLAVO_ORDEN, 0x11);
            esperar();
            // ICW2: base de vectores.
            salida_puerto_8(MAESTRO_DATOS, 0x20);
            esperar();
            salida_puerto_8(ESCLAVO_DATOS, 0x28);
            esperar();
            // ICW3: el esclavo cuelga de la línea 2 del maestro.
            salida_puerto_8(MAESTRO_DATOS, 0x04);
            esperar();
            salida_puerto_8(ESCLAVO_DATOS, 0x02);
            esperar();
            // ICW4: modo 8086.
            salida_puerto_8(MAESTRO_DATOS, 0x01);
            esperar();
            salida_puerto_8(ESCLAVO_DATOS, 0x01);
            esperar();
            // Todas las líneas enmascaradas.
            salida_puerto_8(MAESTRO_DATOS, 0xFF);
            salida_puerto_8(ESCLAVO_DATOS, 0xFF);
        }
    });
}

/// Inicia los IOAPIC: apaga el PIC, mapea cada IOAPIC de la MADT, lee su
/// versión y su número de entradas y enmascara todas las líneas.
///
/// Se llama una vez, en la CPU de arranque, después de `acpi::iniciar` y de
/// iniciar la memoria y antes de habilitar interrupciones de aparatos.
pub fn iniciar() -> Result<(), Error> {
    if TABLA.intentar_obtener().is_some() {
        return Err(Error::YaExiste);
    }
    if acpi::madt::tiene_pic_8259() {
        deshabilitar_pic();
    }

    let mut tabla = Tabla {
        cantidad: 0,
        ioapics: [IoApic::VACIO; MAX_IOAPIC],
    };
    let acceso = ACCESO.lock();
    for registrado in acpi::madt::ioapics() {
        if tabla.cantidad == MAX_IOAPIC {
            crate::aviso!("IOAPIC: hay más de {} IOAPIC; se ignoran los demás", MAX_IOAPIC);
            break;
        }
        if registrado.direccion == 0 {
            crate::aviso!("IOAPIC {}: la MADT da la dirección 0; se ignora", registrado.id);
            continue;
        }
        let base = match mapear(registrado.direccion, LARGO_VENTANA, Cache::SinCache) {
            Ok(b) => b,
            Err(e) => {
                crate::aviso!("IOAPIC {}: no se pudo mapear {:#x} ({:?})", registrado.id, registrado.direccion, e);
                continue;
            }
        };
        let mut io = IoApic {
            id: registrado.id,
            base,
            gsi_base: registrado.gsi_base,
            entradas: 0,
            version: 0,
        };
        let registro_version = io.leer(REG_VERSION);
        if registro_version == 0xFFFF_FFFF || registro_version == 0 {
            crate::aviso!(
                "IOAPIC {}: no responde en {:#x} (versión {:#x}); se ignora",
                registrado.id,
                registrado.direccion,
                registro_version
            );
            continue;
        }
        io.version = (registro_version & 0xFF) as u8;
        io.entradas = ((registro_version >> 16) & 0xFF) + 1;

        // Todas las líneas enmascaradas, con destino 0.
        for pin in 0..io.entradas {
            io.escribir_entrada(pin, BIT_MASCARA, 0);
        }

        // Aviso si los rangos de GSI se pisan con uno anterior.
        for previo in &tabla.ioapics[..tabla.cantidad] {
            let fin_previo = previo.gsi_base + previo.entradas;
            let fin_nuevo = io.gsi_base + io.entradas;
            if io.gsi_base < fin_previo && previo.gsi_base < fin_nuevo {
                crate::aviso!(
                    "IOAPIC {}: sus GSI {}..{} se pisan con los del IOAPIC {}",
                    io.id,
                    io.gsi_base,
                    fin_nuevo,
                    previo.id
                );
            }
        }
        crate::info!(
            "IOAPIC {}: {:#x}, versión {:#x}, GSI {}..{}",
            io.id,
            registrado.direccion,
            io.version,
            io.gsi_base,
            io.gsi_base + io.entradas
        );
        tabla.ioapics[tabla.cantidad] = io;
        tabla.cantidad += 1;
    }
    drop(acceso);

    if tabla.cantidad == 0 {
        return Err(Error::NoEncontrado);
    }
    let _ = TABLA.iniciar(tabla);
    Ok(())
}

/// Cantidad de IOAPIC iniciados.
pub fn cantidad() -> usize {
    TABLA.intentar_obtener().map_or(0, |t| t.cantidad)
}

/// Líneas del IOAPIC con ese ID (0 si no está o no respondió).
pub fn entradas_de(id: u8) -> u32 {
    let ioapics = TABLA.intentar_obtener().map_or(&[][..], |t| &t.ioapics[..t.cantidad]);
    ioapics.iter().find(|io| io.id == id).map_or(0, |io| io.entradas)
}

/// Desde ahora las líneas se programan con lo que diga `remapeo`. Se llama una
/// vez, con el remapeo ya encendido y antes de enrutar ninguna: una línea
/// programada sin él no podría entregar nada (`EstadoIncorrecto`).
pub fn fijar_remapeo(remapeo: Remapeo) -> Result<(), Error> {
    let tabla = TABLA.intentar_obtener().ok_or(Error::EstadoIncorrecto)?;
    let _acceso = ACCESO.lock();
    for io in &tabla.ioapics[..tabla.cantidad] {
        if let Some(pin) = (0..io.entradas).find(|&pin| io.leer_entrada(pin).0 & 0xFF != 0) {
            crate::error!("IOAPIC {}: la línea {} ya estaba enrutada al encender el remapeo", io.id, pin);
            return Err(Error::EstadoIncorrecto);
        }
    }
    REMAPEO.iniciar(remapeo).map_err(|_| Error::YaExiste)
}

/// Busca el IOAPIC que atiende `gsi` y el pin dentro de él.
fn buscar(gsi: u32) -> Result<(IoApic, u32), Error> {
    let tabla = TABLA.intentar_obtener().ok_or(Error::EstadoIncorrecto)?;
    for io in &tabla.ioapics[..tabla.cantidad] {
        if gsi >= io.gsi_base && gsi - io.gsi_base < io.entradas {
            return Ok((*io, gsi - io.gsi_base));
        }
    }
    Err(Error::NoEncontrado)
}

/// Resuelve los `Defecto`: por debajo del GSI 16 manda la convención de ISA
/// (flanco, activo alto); de ahí en adelante la de PCI (nivel, activo bajo).
fn resolver(gsi: u32, disparo: Disparo, polaridad: Polaridad) -> (bool, bool) {
    let es_isa = gsi < LIMITE_GSI_ISA;
    let nivel = match disparo {
        Disparo::Nivel => true,
        Disparo::Flanco => false,
        Disparo::Defecto => !es_isa,
    };
    let baja = match polaridad {
        Polaridad::Baja => true,
        Polaridad::Alta => false,
        Polaridad::Defecto => !es_isa,
    };
    (nivel, baja)
}

/// Programa la línea `gsi`: modo de entrega fijo, destino físico `apic_destino`,
/// vector `vector`. La línea queda **enmascarada**; hay que llamar a
/// `desenmascarar` para abrirla.
///
/// `Disparo::Defecto` y `Polaridad::Defecto` significan la convención de ISA
/// para los GSI 0 a 15 y la de PCI (nivel, activo bajo) para los demás.
/// Sin remapeo, el destino debe ser un APIC ID de 8 bits menor que 0xFF.
pub fn enrutar(
    gsi: u32,
    vector: u8,
    apic_destino: u32,
    disparo: Disparo,
    polaridad: Polaridad,
) -> Result<(), Error> {
    if vector < 0x10 {
        return Err(Error::ArgumentoInvalido);
    }
    let remapeo = REMAPEO.intentar_obtener();
    if remapeo.is_none() && apic_destino >= 0xFF {
        return Err(Error::FueraDeRango);
    }
    let (io, pin) = buscar(gsi)?;
    let (nivel, baja) = resolver(gsi, disparo, polaridad);
    let mut bajo = u32::from(vector) | BIT_MASCARA;
    if nivel {
        bajo |= BIT_NIVEL;
    }
    if baja {
        bajo |= BIT_POLARIDAD_BAJA;
    }
    let alto = match remapeo {
        None => apic_destino << 24,
        Some(remapear) => {
            // La línea se cierra antes de cambiar a dónde va.
            enmascarar(gsi)?;
            let linea = remapear(io.id, pin, vector, apic_destino, nivel)?;
            bajo |= linea.bajo;
            linea.alto
        }
    };
    let _acceso = ACCESO.lock();
    io.escribir_entrada(pin, bajo, alto);
    Ok(())
}

/// Enmascara la línea `gsi`.
pub fn enmascarar(gsi: u32) -> Result<(), Error> {
    let (io, pin) = buscar(gsi)?;
    let _acceso = ACCESO.lock();
    let (bajo, alto) = io.leer_entrada(pin);
    io.escribir_entrada(pin, bajo | BIT_MASCARA, alto);
    Ok(())
}

/// Abre la línea `gsi` (debe haberse programado antes con `enrutar`).
pub fn desenmascarar(gsi: u32) -> Result<(), Error> {
    let (io, pin) = buscar(gsi)?;
    let _acceso = ACCESO.lock();
    let (bajo, alto) = io.leer_entrada(pin);
    io.escribir_entrada(pin, bajo & !BIT_MASCARA, alto);
    Ok(())
}

/// Avisa al IOAPIC que terminó la atención de una interrupción por nivel.
///
/// Con versión 0x20 o posterior se escribe el vector en el registro de EOI.
/// Las versiones anteriores no lo tienen: se limpia el IRR remoto pasando la
/// línea un instante a flanco, enmascarada. Hace falta solo si el EOI del APIC
/// local no se difunde a los IOAPIC.
pub fn eoi_nivel(gsi: u32, vector: u8) -> Result<(), Error> {
    let (io, pin) = buscar(gsi)?;
    let _acceso = ACCESO.lock();
    if io.version >= VERSION_CON_EOI {
        // SEGURIDAD: el registro de EOI está dentro de la ventana mapeada sin
        // caché y es de 32 bits alineado.
        unsafe { write_volatile((io.base + DESPLAZ_EOI) as *mut u32, u32::from(vector)) };
        return Ok(());
    }
    let (bajo, alto) = io.leer_entrada(pin);
    if bajo & BIT_NIVEL != 0 && bajo & BIT_IRR_REMOTO != 0 {
        io.escribir_entrada(pin, (bajo & !BIT_NIVEL) | BIT_MASCARA, alto);
        io.escribir_entrada(pin, bajo, alto);
    }
    Ok(())
}

/// GSI, disparo y polaridad de una IRQ de ISA, aplicando las sobrescrituras de
/// la MADT. Sin sobrescritura: el mismo número, flanco y activo alto. Los
/// valores devueltos nunca son `Defecto`.
pub fn gsi_de_irq_isa(irq: u8) -> (u32, Disparo, Polaridad) {
    for s in acpi::madt::sobrescrituras() {
        if s.bus == 0 && s.irq_origen == irq {
            let disparo = match s.disparo {
                Disparo::Defecto => Disparo::Flanco,
                otro => otro,
            };
            let polaridad = match s.polaridad {
                Polaridad::Defecto => Polaridad::Alta,
                otra => otra,
            };
            return (s.gsi, disparo, polaridad);
        }
    }
    (u32::from(irq), Disparo::Flanco, Polaridad::Alta)
}
