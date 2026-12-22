//! Máquinas virtuales con aparatos virtuales: invitados propios que ejercitan
//! desde dentro cada aparato de la plataforma. El armado común (`probar`,
//! `armar`, `pvh`, `correr_hasta_el_fin`, `palabra`) sirve a cualquier prueba
//! que necesite una máquina virtual completa.

mod invitado;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use maquinas::interfaz::{AparatoVirtual, EspacioBus};
use maquinas::{Arranque, Configuracion, ErrorMaquina, Estado, Maquina};
use nv::hilo;
use nv::interfaz::TipoRecurso;
use nv::sinc::Mutex;
use nv::tiempo::{self, Duracion, FechaHora};
use nv::{Manija, Recurso};

use crate::apoyo::en_hilo;
use crate::ctx::Ctx;
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

/// Memoria de las máquinas de prueba.
pub const MEMORIA: u64 = 16 << 20;
/// Donde el invitado de prueba deja sus resultados, palabras de 32 bits.
pub const RESULTADOS: u64 = 0x9_0000;
/// Plazo para que un invitado termine.
const PLAZO_INVITADO_MS: u64 = 3000;
/// Aparato de prueba del anfitrión.
const APARATO: u64 = 0xD000_0000;

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx) {
    informe.seccion("máquinas virtuales");
    informe.probar("Modo real: programa plano, serie con REP OUTSB, IRQ 0 por el PIC, apagado", || probar(ctx, modo_real));
    informe.probar("CPUID, MSR, #GP en un MSR que no existe y APIC de arranque", || probar(ctx, cpuid_y_msr));
    informe.probar("MMIO en 32 bits: cada forma de instrucción contra un aparato", || probar(ctx, mmio));
    informe.probar("Modo largo: MMIO de 64 bits, relativo a RIP, CR8 y DR", || probar(ctx, modo_largo));
    informe.probar("Temporizador del APIC: un disparo, periódico, TPR, plazo TSC, x2APIC", || probar(ctx, temporizador_apic));
    informe.probar("PIT: IRQ 0 por el PIC y por el IOAPIC, canal 2 con el puerto 0x61", || probar(ctx, pit));
    informe.probar("HPET: contador, por nivel, periódico, MSI y reemplazo heredado", || probar(ctx, hpet));
    informe.probar("Reloj de tiempo real: fecha, CMOS e IRQ 8 periódica", || probar(ctx, rtc));
    informe.probar("Serie 16550: lazo, ida y vuelta con IRQ 4", || probar(ctx, serie));
    informe.probar("8042: autoprueba, teclado con IRQ 1 y ratón con IRQ 12", || probar(ctx, teclado_y_raton));
    informe.probar("Dos procesadores: INIT, SIPI, IPI en los dos sentidos y NMI", || probar(ctx, dos_procesadores));
    informe.probar("ACPI: RSDP, XSDT, FADT, MADT, DSDT y apagado según la FADT", || probar(ctx, acpi));
    informe.probar("ACPI: botón de encendido por SCI", || probar(ctx, boton));
    informe.probar("Pausa y reanudación", || probar(ctx, pausa));
    informe.probar("Reinicio por 0xCF9 y por el 8042", || probar(ctx, reinicios));
    informe.probar("Triple fallo: la máquina se detiene con su volcado", || probar(ctx, triple_fallo));
    informe.seccion("aparatos virtuales: PCI y virtio");
    crate::pruebas::maquinas_virtio::ejecutar(informe, ctx);
}

// --- Armado común ----------------------------------------------------------------

/// Corre una prueba en un hilo con plazo, con un recurso de virtualización.
pub fn probar(ctx: &Ctx, prueba: fn(Recurso) -> R) -> R {
    let recurso = ctx.raiz()?.derivar(TipoRecurso::Virtualizacion).en("RecursoDerivar(Virtualizacion)")?;
    let manija: Manija = recurso.duplicar_igual().en("ManijaDuplicar")?;
    // Los hilos propios acotan la prueba aunque el monitor se cuelgue.
    en_hilo("maquina-de-prueba", 4 * PLAZO_INVITADO_MS, move || {
        prueba(Recurso::desde_manija(manija)).map_err(|f| (f.error(), String::from(f.descripcion())))
    })?
    .map_err(|(error, texto)| match error {
        Some(e) => Falla::con_error(texto, e),
        None => Falla::texto(texto),
    })
}

fn falla(e: ErrorMaquina) -> Falla {
    match e.error {
        Some(error) => Falla::con_error(e.causa, error),
        None => Falla::texto(e.causa),
    }
}

/// Una máquina de `MEMORIA` bytes, sin correr todavía.
pub fn armar(recurso: Recurso, arranque: Arranque, procesadores: u32) -> Result<Maquina, Falla> {
    Maquina::nueva(Configuracion {
        recurso,
        memoria: MEMORIA,
        procesadores,
        arranque,
        reiniciar_ante_triple_fallo: false,
    })
    .map_err(falla)
}

/// Envuelve código para 1 MiB en un ELF de 64 bits con la nota PVH.
pub fn imagen_pvh(codigo: &[u8]) -> Vec<u8> {
    const ENTRADA: u64 = 0x10_0000;
    const NOTA: u64 = 64 + 2 * 56;
    const CODIGO: u64 = NOTA + 20;
    let mut e = Vec::new();
    e.extend_from_slice(b"\x7FELF\x02\x01\x01\0\0\0\0\0\0\0\0\0");
    e.extend_from_slice(&2u16.to_le_bytes());
    e.extend_from_slice(&62u16.to_le_bytes());
    e.extend_from_slice(&1u32.to_le_bytes());
    for v in [ENTRADA, 64, 0] {
        e.extend_from_slice(&v.to_le_bytes());
    }
    e.extend_from_slice(&0u32.to_le_bytes());
    for v in [64u16, 56, 2, 0, 0, 0] {
        e.extend_from_slice(&v.to_le_bytes());
    }
    let largo = codigo.len() as u64;
    for (tipo, desde, fisica, bytes) in [(4u32, NOTA, 0, 20), (1, CODIGO, ENTRADA, largo)] {
        e.extend_from_slice(&tipo.to_le_bytes());
        e.extend_from_slice(&7u32.to_le_bytes());
        for v in [desde, fisica, fisica, bytes, bytes, 4] {
            e.extend_from_slice(&v.to_le_bytes());
        }
    }
    // XEN_ELFNOTE_PHYS32_ENTRY.
    for v in [4u32, 4, 18] {
        e.extend_from_slice(&v.to_le_bytes());
    }
    e.extend_from_slice(b"Xen\0");
    e.extend_from_slice(&(ENTRADA as u32).to_le_bytes());
    e.extend_from_slice(codigo);
    e
}

/// Arranque PVH de `codigo` con su línea de órdenes.
pub fn pvh(codigo: &[u8], ordenes: &str) -> Arranque {
    Arranque::Pvh { imagen: imagen_pvh(codigo), ordenes: String::from(ordenes), modulos: Vec::new() }
}

/// Espera a que la máquina llegue a `Apagada`; si no, la falla lleva el estado
/// y el volcado de sus procesadores.
pub fn esperar_apagado(maquina: &Maquina, ms: u64) -> Result<(), Falla> {
    match maquina.esperar(ms) {
        Estado::Apagada => Ok(()),
        Estado::Fallo(volcado) => Err(Falla::texto(format!("la máquina falló: {}", volcado))),
        estado => Err(Falla::texto(format!(
            "en {} ms no se apagó (está {:?}; {:?})\n{}",
            ms,
            estado,
            maquina.contadores(),
            maquina.volcar(500)
        ))),
    }
}

pub fn correr_hasta_el_fin(maquina: &Maquina) -> Result<(), Falla> {
    maquina.correr().map_err(falla)?;
    esperar_apagado(maquina, PLAZO_INVITADO_MS)
}

fn leer<const N: usize>(maquina: &Maquina, direccion: u64) -> Result<[u8; N], Falla> {
    let mut b = [0u8; N];
    maquina
        .memoria()
        .leer(direccion, &mut b)
        .map_err(|e| Falla::texto(format!("leer {} bytes en {:#x}: {:?}", N, direccion, e)))?;
    Ok(b)
}

/// La palabra `n` de los resultados del invitado.
pub fn palabra(maquina: &Maquina, n: u64) -> Result<u32, Falla> {
    Ok(u32::from_le_bytes(leer(maquina, RESULTADOS + 4 * n)?))
}

/// Falla si el invitado de prueba recibió algo por un vector que no esperaba.
fn sin_sorpresas(maquina: &Maquina) -> Result<(), Falla> {
    exigir(palabra(maquina, 120)? != 0xBAD0_BAD0, || {
        let pila: Vec<u32> = (121..124).map(|n| palabra(maquina, n).unwrap_or(0)).collect();
        format!("el invitado recibió una interrupción o excepción que no esperaba; su pila: {:x?}", pila)
    })
}

/// Comprueba las palabras `(número, qué es, valor)`.
fn comprobar(maquina: &Maquina, esperadas: &[(u64, &str, u32)]) -> Result<(), Falla> {
    sin_sorpresas(maquina)?;
    let mut mal = Vec::new();
    for &(n, que, esperado) in esperadas {
        let v = palabra(maquina, n)?;
        if v != esperado {
            mal.push(format!("{} = {:#x} y debía ser {:#x}", que, v, esperado));
        }
    }
    exigir(mal.is_empty(), || mal.join("; "))
}

/// La máquina del invitado de prueba `letra`.
fn invitado_de_prueba(recurso: Recurso, letra: &str, procesadores: u32) -> Result<Maquina, Falla> {
    armar(recurso, pvh(invitado::PC, letra), procesadores)
}

fn correr_prueba(recurso: Recurso, letra: &str, procesadores: u32) -> Result<Maquina, Falla> {
    let maquina = invitado_de_prueba(recurso, letra, procesadores)?;
    correr_hasta_el_fin(&maquina)?;
    sin_sorpresas(&maquina)?;
    Ok(maquina)
}

fn medido(maquina: &Maquina) -> String {
    let c = maquina.contadores();
    format!("{} salidas ({} de puertos, {} de MMIO, {} de MSR, {} de HLT)", c.salidas, c.puertos, c.mmio, c.msr, c.hlt)
}

// --- Las pruebas -----------------------------------------------------------------

fn modo_real(recurso: Recurso) -> R {
    let arranque = Arranque::Plano { programa: invitado::REAL.to_vec(), direccion: 0x8000, entrada: 0x8000 };
    let maquina = armar(recurso, arranque, 1)?;
    correr_hasta_el_fin(&maquina)?;
    let texto = maquina.serie().recibir();
    exigir(texto == b"modo real\n", || format!("por el serie salió {:?}", String::from_utf8_lossy(&texto)))?;
    let cuenta = u16::from_le_bytes(leer(&maquina, 0x6000)?);
    exigir(cuenta == 5, || format!("contó {} interrupciones del PIT y eran 5", cuenta))?;
    Ok(dice("escribió por el serie, contó 5 IRQ 0 y se apagó", medido(&maquina)))
}

fn cpuid_y_msr(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "a", 1)?;
    comprobar(
        &maquina,
        &[
            (3, "identificador del APIC", 0),
            (4, "EBX alto de CPUID 1", palabra(&maquina, 4)? & 0x00FF_FFFF),
            (5, "versión del APIC", 0x0005_0014),
            (7, "#GP recibidas", 1),
            (8, "diferencia alta de dos RDTSC", 0),
            (9, "firma del monitor", u32::from_le_bytes(*b"Nuva")),
            (10, "ECX tras REP OUTSB", 0),
        ],
    )?;
    let (ecx1, ecx_ext, base, efer) = (palabra(&maquina, 0)?, palabra(&maquina, 1)?, palabra(&maquina, 2)?, palabra(&maquina, 6)?);
    exigir(ecx1 & (1 << 31) != 0 && ecx1 & (1 << 21) != 0, || format!("CPUID 1 sin hipervisor o sin x2APIC: {:#x}", ecx1))?;
    exigir(ecx1 & (1 << 3) == 0 && ecx_ext & (1 << 2) == 0, || format!("CPUID ofrece MONITOR o SVM: {:#x} {:#x}", ecx1, ecx_ext))?;
    exigir(base & 0xFFFF_F900 == 0xFEE0_0900, || format!("IA32_APIC_BASE = {:#x}", base))?;
    exigir(efer & 0x500 == 0, || format!("EFER en modo protegido = {:#x}", efer))?;
    let texto = maquina.serie().recibir();
    exigir(texto == b"hola", || format!("por el serie salió {:?}", String::from_utf8_lossy(&texto)))?;
    let desconocidos = maquina.contadores().msr_desconocidos;
    exigir(desconocidos >= 1, || String::from("no contó el MSR que no existe"))?;
    Ok(dice("leyó CPUID, sus MSR y recibió #GP", format!("CPUID.1 ECX {:#x}", ecx1)))
}

/// Un aparato que guarda lo que se le escribe.
struct Registros(Mutex<[u8; 4096]>);

impl AparatoVirtual for Registros {
    fn nombre(&self) -> &str {
        "registros-de-prueba"
    }

    fn leer(&self, desplazamiento: u64, datos: &mut [u8]) {
        let r = self.0.tomar();
        for (i, b) in datos.iter_mut().enumerate() {
            *b = r.get(desplazamiento as usize + i).copied().unwrap_or(0xFF);
        }
    }

    fn escribir(&self, desplazamiento: u64, datos: &[u8]) {
        let mut r = self.0.tomar();
        for (i, &b) in datos.iter().enumerate() {
            if let Some(d) = r.get_mut(desplazamiento as usize + i) {
                *d = b;
            }
        }
    }
}

fn con_aparato(recurso: Recurso, letra: &str) -> Result<(Maquina, Arc<Registros>), Falla> {
    let maquina = invitado_de_prueba(recurso, letra, 1)?;
    let aparato = Arc::new(Registros(Mutex::new([0; 4096])));
    exigir(maquina.bus().agregar(EspacioBus::Mmio, APARATO, 4096, aparato.clone()), || {
        String::from("el bus rechazó el aparato de prueba")
    })?;
    correr_hasta_el_fin(&maquina)?;
    sin_sorpresas(&maquina)?;
    Ok((maquina, aparato))
}

fn mmio(recurso: Recurso) -> R {
    let (maquina, aparato) = con_aparato(recurso, "b")?;
    comprobar(
        &maquina,
        &[
            (0, "MOV de 32 bits", 0x1122_3344),
            (1, "MOVZX de byte", 0x44),
            (2, "MOVSX de byte", 0xFFFF_FF80),
            (3, "MOVZX de palabra", 0x5566),
            (4, "MOVSX de palabra", 0xFFFF_8001),
            (5, "banderas de TEST", 0),
            (6, "CMP tras ADD, OR, AND, SUB y XOR", 1),
            (7, "XCHG", 0x0122_33BF),
            (8, "ADD registro, memoria", 100),
            (9, "BTS y BT", 1),
            (10, "LOCK XADD", 0),
            (11, "LOCK CMPXCHG", 1),
            (12, "acarreo de ADC", 1),
            (13, "ECX tras REP STOSD", 0),
            (14, "REP MOVSB y MOVSW", 1),
            (15, "LODSD", u32::from_le_bytes(*b"Nuva")),
            (16, "MOV con índice y escala", 0x600D_F00D),
            (17, "lectura sin aparato", u32::MAX),
            (18, "lectura en un hueco", u32::MAX),
        ],
    )?;
    let r = aparato.0.tomar();
    let w = |d: usize| u32::from_le_bytes([r[d], r[d + 1], r[d + 2], r[d + 3]]);
    let finales = [
        (0, 0xAAAA_AAAAu32),
        (4, 0x0076_5566),
        (8, 0x3501_4540),
        (12, 0x80BA_BABE),
        (28, 8),
        (32, 99),
        (36, 0),
        (0x64, 0x0BAD_CAFE),
        (0x100, 0x0102_0304),
        (0x13C, 0x0102_0304),
        (0x140, 0),
    ];
    let mal: Vec<String> = finales
        .iter()
        .filter(|&&(d, v)| w(d) != v)
        .map(|&(d, v)| format!("el aparato tiene {:#x} en {:#x} y debía tener {:#x}", w(d), d, v))
        .collect();
    exigir(mal.is_empty(), || mal.join("; "))?;
    Ok(dice("19 lecturas y el estado del aparato coinciden", medido(&maquina)))
}

fn modo_largo(recurso: Recurso) -> R {
    let (maquina, _) = con_aparato(recurso, "c")?;
    let esperadas: [(&str, u64); 12] = [
        ("MOV de 64 bits", 0x1122_3344_5566_7788),
        ("MOVSXD", 0xFFFF_FFFF_8000_0000),
        ("MOVZX de byte a 64", 0x88),
        ("MOV inmediato con signo", 0xFFFF_FFFF_FFFF_FFFE),
        ("ADD de 64 bits", 0x86),
        ("byte de SIL con REX", 0xAB),
        ("relativo a RIP", 0x00AB_CDEF),
        ("REP STOSQ", 0x5A5A_5A5A_A5A5_A5A5),
        ("índice R13 con escala", 0x77),
        ("TPR tras MOV a CR8", 0x50),
        ("MOV desde CR8", 5),
        ("DR0", 0xABC),
    ];
    let mut mal = Vec::new();
    for (i, (que, v)) in esperadas.iter().enumerate() {
        let leido = u64::from_le_bytes(leer(&maquina, RESULTADOS + 8 * i as u64)?);
        if leido != *v {
            mal.push(format!("{} = {:#x} y debía ser {:#x}", que, leido, v));
        }
    }
    let efer = u64::from_le_bytes(leer(&maquina, RESULTADOS + 96)?);
    if efer & 0x500 != 0x500 {
        mal.push(format!("EFER en modo largo = {:#x}", efer));
    }
    exigir(mal.is_empty(), || mal.join("; "))?;
    Ok(dice("entró en modo largo y todo coincide", medido(&maquina)))
}

fn temporizador_apic(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "d", 1)?;
    let plazo_tsc = u32::from(tiempo::frecuencia_tsc_hz() != 0);
    comprobar(
        &maquina,
        &[
            (0, "interrupciones de un disparo", 1),
            (3, "interrupciones tapadas por el TPR", 0),
            (5, "interrupciones por plazo de TSC", plazo_tsc),
            (6, "identificador x2APIC", 0),
            (7, "IPI a sí mismo en x2APIC", 2),
        ],
    )?;
    let (periodicas, cuenta, liberadas) = (palabra(&maquina, 1)?, palabra(&maquina, 2)?, palabra(&maquina, 4)?);
    exigir(periodicas >= 11, || format!("el modo periódico dio {} interrupciones", periodicas))?;
    exigir(cuenta <= 1_000_000, || format!("la cuenta actual es {} y la inicial 1000000", cuenta))?;
    exigir(liberadas >= 1, || String::from("bajar el TPR no entregó la interrupción pendiente"))?;
    let ventanas = maquina.contadores().ventanas;
    Ok(dice("los tres modos y el TPR", format!("{} periódicas, {} ventanas de interrupción", periodicas, ventanas)))
}

fn pit(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "e", 1)?;
    let (pic, ioapic, canal2) = (palabra(&maquina, 0)?, palabra(&maquina, 1)?, palabra(&maquina, 2)?);
    exigir(pic >= 10 && ioapic >= 10, || format!("IRQ 0 llegó {} veces por el PIC y {} por el IOAPIC", pic, ioapic))?;
    // 10 ms son 35795 tics del temporizador PM; con la máquina cargada, más.
    exigir(canal2 >= 30_000, || format!("el canal 2 venció a los {} tics de PM y son 35795", canal2))?;
    Ok(dice("canales 0 y 2", format!("10 ms del canal 2 = {} tics de PM", canal2)))
}

fn hpet(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "f", 1)?;
    let (capacidades, periodo_fs, avance) = (palabra(&maquina, 0)?, palabra(&maquina, 1)?, palabra(&maquina, 2)?);
    exigir((capacidades >> 8) & 0x1F == 2 && periodo_fs != 0 && periodo_fs <= 100_000_000, || {
        format!("capacidades {:#x}, periodo {} fs", capacidades, periodo_fs)
    })?;
    let dos_ms = 2_000_000_000_000 / u64::from(periodo_fs);
    exigir(u64::from(avance) >= dos_ms * 3 / 4, || format!("en 2 ms avanzó {} y son {}", avance, dos_ms))?;
    comprobar(&maquina, &[(3, "interrupciones por nivel", 1), (5, "interrupciones por MSI", 1)])?;
    let (periodicas, heredadas) = (palabra(&maquina, 4)?, palabra(&maquina, 6)?);
    exigir(periodicas >= 5 && heredadas >= 3, || format!("periódicas {}, por reemplazo heredado {}", periodicas, heredadas))?;
    Ok(dice("tres comparadores y el contador", format!("{} tics en 2 ms", avance)))
}

fn bcd(v: i32) -> u32 {
    (((v / 10) << 4) | (v % 10)) as u32
}

fn rtc(recurso: Recurso) -> R {
    let anio = FechaHora::ahora().anio;
    let maquina = correr_prueba(recurso, "g", 1)?;
    comprobar(&maquina, &[(1, "año", bcd(anio % 100)), (2, "siglo", bcd(anio / 100)), (3, "CMOS", 0x5C)])?;
    let (d, cuenta, banderas, hora) = (palabra(&maquina, 0)?, palabra(&maquina, 4)?, palabra(&maquina, 5)?, palabra(&maquina, 6)?);
    exigir(d & 0x80 != 0 && hora <= 0x23, || format!("registro D {:#x}, hora {:#x}", d, hora))?;
    exigir(cuenta >= 20 && banderas & 0xC0 == 0xC0, || format!("IRQ 8 {} veces, banderas {:#x}", cuenta, banderas))?;
    Ok(dice("fecha del anfitrión, CMOS y 20 interrupciones a 1024 Hz", format!("año {}", anio)))
}

/// Espera a que el invitado mande `esperado` por el serie.
fn esperar_texto(maquina: &Maquina, esperado: &[u8]) -> Result<(), Falla> {
    let texto = maquina.serie().recibir_hasta(PLAZO_INVITADO_MS, |t| t.windows(esperado.len()).any(|v| v == esperado));
    exigir(texto.windows(esperado.len()).any(|v| v == esperado), || {
        format!(
            "el invitado no mandó {:?} (mandó {:?}; {:?})\n{}",
            String::from_utf8_lossy(esperado),
            String::from_utf8_lossy(&texto),
            maquina.estado(),
            maquina.volcar(500)
        )
    })
}

fn serie(recurso: Recurso) -> R {
    let maquina = invitado_de_prueba(recurso, "h", 1)?;
    maquina.correr().map_err(falla)?;
    esperar_texto(&maquina, b"listo\n")?;
    maquina.serie().enviar(b"hola\n");
    esperar_texto(&maquina, b"hola\n")?;
    esperar_apagado(&maquina, PLAZO_INVITADO_MS)?;
    comprobar(&maquina, &[(0, "byte en lazo", 0xAE), (1, "bytes recibidos", 5)])?;
    Ok(dice("recibió 5 bytes por interrupción y los devolvió", medido(&maquina)))
}

fn teclado_y_raton(recurso: Recurso) -> R {
    let maquina = invitado_de_prueba(recurso, "i", 1)?;
    maquina.correr().map_err(falla)?;
    esperar_texto(&maquina, b"listo\n")?;
    // La tecla «a» del juego 2 y un movimiento con el botón izquierdo.
    maquina.ps2().tecla(0x1C, false, true);
    maquina.ps2().raton(5, -3, 0, 1);
    esperar_apagado(&maquina, PLAZO_INVITADO_MS)?;
    comprobar(
        &maquina,
        &[
            (0, "autoprueba del 8042", 0x55),
            (1, "acuse del reinicio", 0xFA),
            (2, "autoprueba del teclado", 0xAA),
            (3, "acuse del ratón", 0xFA),
            (4, "identificador del ratón", 0),
            (5, "acuse al habilitar el ratón", 0xFA),
            (6, "tecla traducida", 0x1E),
            (7, "paquete del ratón", 0x00FD_0529),
        ],
    )?;
    Ok(dice("teclado y ratón", medido(&maquina)))
}

fn dos_procesadores(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "j", 2)?;
    comprobar(
        &maquina,
        &[
            (0, "arranques del segundo procesador", 1),
            (1, "identificador del segundo", 1),
            (2, "IPI recibidas por el segundo", 1),
            (3, "NMI recibidas por el segundo", 1),
        ],
    )?;
    Ok(dice("el segundo arrancó una sola vez con dos SIPI", medido(&maquina)))
}

fn acpi(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "k", 2)?;
    comprobar(
        &maquina,
        &[
            (0, "suma del RSDP", 0),
            (1, "firma de la XSDT", u32::from_le_bytes(*b"XSDT")),
            (2, "PM1a_CNT de la FADT", 0x604),
            (3, "sumas de las tablas", 0),
            (4, "APIC locales en la MADT", 2),
            (5, "firma de la DSDT", u32::from_le_bytes(*b"DSDT")),
        ],
    )?;
    Ok(dice("recorrió las tablas y se apagó con ellas", medido(&maquina)))
}

fn boton(recurso: Recurso) -> R {
    let maquina = invitado_de_prueba(recurso, "m", 1)?;
    maquina.correr().map_err(falla)?;
    esperar_texto(&maquina, b"listo\n")?;
    maquina.boton_encendido();
    esperar_apagado(&maquina, PLAZO_INVITADO_MS)?;
    comprobar(&maquina, &[(1, "SCI recibidas", 1)])?;
    let estado = palabra(&maquina, 0)?;
    exigir(estado & 0x100 != 0, || format!("PM1_STS = {:#x} sin el botón", estado))?;
    Ok(dice("el invitado recibió el botón", medido(&maquina)))
}

fn pausa(recurso: Recurso) -> R {
    let maquina = invitado_de_prueba(recurso, "p", 1)?;
    maquina.correr().map_err(falla)?;
    let vueltas = || palabra(&maquina, 0);
    let esperar_avance = |desde: u32| -> Result<u32, Falla> {
        for _ in 0..100 {
            let v = vueltas()?;
            if v != desde {
                return Ok(v);
            }
            hilo::dormir(Duracion::desde_ms(5));
        }
        Err(Falla::texto(format!("el invitado no avanza de {}\n{}", desde, maquina.volcar(500))))
    };
    esperar_avance(0)?;
    maquina.pausar().map_err(falla)?;
    let parado = vueltas()?;
    hilo::dormir(Duracion::desde_ms(20));
    let despues = vueltas()?;
    exigir(parado == despues && maquina.estado() == Estado::Pausada, || {
        format!("en pausa pasó de {} a {} ({:?})", parado, despues, maquina.estado())
    })?;
    maquina.reanudar();
    let sigue = esperar_avance(parado)?;
    maquina
        .memoria()
        .escribir(RESULTADOS + 4, &1u32.to_le_bytes())
        .map_err(|e| Falla::texto(format!("escribir en el invitado: {:?}", e)))?;
    esperar_apagado(&maquina, PLAZO_INVITADO_MS)?;
    Ok(dice("se detuvo y siguió", format!("parado en {}, siguió a {}", parado, sigue)))
}

fn reinicios(recurso: Recurso) -> R {
    let maquina = correr_prueba(recurso, "r", 1)?;
    comprobar(&maquina, &[(0, "arranques contados en la CMOS", 2)])?;
    let n = maquina.contadores().reinicios;
    exigir(n == 2, || format!("hubo {} reinicios y eran 2", n))?;
    Ok(dice("arrancó tres veces y la CMOS se conservó", medido(&maquina)))
}

fn triple_fallo(recurso: Recurso) -> R {
    let maquina = invitado_de_prueba(recurso, "t", 1)?;
    maquina.correr().map_err(falla)?;
    match maquina.esperar(PLAZO_INVITADO_MS) {
        Estado::Fallo(volcado) if volcado.contains("triple fallo") && volcado.contains("rip ") => {
            let primera = volcado.lines().next().unwrap_or_default();
            Ok(dice("el invitado cargó una IDT vacía", primera))
        }
        estado => Err(Falla::texto(format!("debía fallar por triple fallo y está {:?}", estado))),
    }
}
