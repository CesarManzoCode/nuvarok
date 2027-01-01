//! Llamadas al núcleo: la capa más baja de la biblioteca.
//!
//! `syscall0` … `syscall6` ejecutan la instrucción `syscall` con la convención
//! de `comun::llamadas` (número en `rax`; argumentos en `rdi`, `rsi`, `rdx`,
//! `r10`, `r8`, `r9`; resultado en `rax` y segundo valor en `rdx`; `rcx` y `r11`
//! se destruyen). Encima hay una función tipada por cada `Llamada`, que
//! devuelve `Result<_, Error>` y toma referencias y slices en lugar de punteros
//! y largos. Las que no se pueden hacer seguras (porque el efecto recae sobre
//! el código o la memoria del propio proceso) son `unsafe fn` y dicen en
//! `# Seguridad` lo que exigen.
//!
//! Las manijas se pasan aquí en bruto (`Bruta`, un `u32`); la propiedad y el
//! cierre automático los da `manija::Manija`.

use core::arch::asm;
use core::mem::MaybeUninit;
use core::sync::atomic::AtomicU32;

use comun::aparatos_acpi::{CambioGpio, InfoAparatoAcpi, InfoReposoActivo, PedidoEvaluar, clase_recurso, orden as orden_acpi};
pub use comun::llamadas::Error;
use comun::llamadas::{
    self as interfaz, ArgumentosProceso, Cache, ClasePlanificacion, ConfigContadores, ContadoresErrores, EstadoAer,
    ElementoEspera, EstadoHuesped, GuidEfi, InfoAparato, InfoBarRedimensionable, InfoEnergia, InfoFuncionesVirtuales, InfoRanura, InfoGrupo, InfoHilo,
    EventoSeguridad, InfoPilaSombra, InfoRespaldo, InfoSeguridad, PedidoRespaldo, PoliticaRespaldo, ResultadoRespaldo,
    InfoManija, InfoPantalla, InfoProceso, InfoRegion, InfoVariablesEfi, Instante, Llamada,
    LlamadaCanal, ManijaEnMensaje, MarcoAviso, MedicionesCpu, MedicionesSistema, ModoInterrupcion,
    NombreVariableEfi, OperacionMemoria, OperacionPaginador, Paquete, PlataformaInterrupcion,
    PoliticaFrecuencia, ProgramaCargado, PruebaDepurador, SalidaHuesped, SalidaInvitado, Suspension,
    TipoRecurso, resultado,
};

/// Manija en bruto, tal como la ve el núcleo.
pub type Bruta = interfaz::Manija;

/// Lo que devuelve una llamada: `rax` (con signo) y `rdx`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retorno {
    pub rax: i64,
    pub rdx: u64,
}

impl Retorno {
    /// `rax` como resultado.
    pub const fn valor(self) -> Result<u64, Error> {
        resultado(self.rax)
    }

    /// `rax` y `rdx` como resultado.
    pub const fn par(self) -> Result<(u64, u64), Error> {
        match resultado(self.rax) {
            Ok(v) => Ok((v, self.rdx)),
            Err(e) => Err(e),
        }
    }

    /// Solo importa si hubo error.
    pub const fn nada(self) -> Result<(), Error> {
        match resultado(self.rax) {
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Un valor de `rax` que es una manija.
    pub fn manija(self) -> Result<Bruta, Error> {
        let v = self.valor()?;
        Bruta::try_from(v).map_err(|_| Error::Interno)
    }

    /// Un valor de `rax` que es un tamaño o una cuenta.
    pub fn tamano(self) -> Result<usize, Error> {
        let v = self.valor()?;
        usize::try_from(v).map_err(|_| Error::Interno)
    }
}

/// Error de una llamada que escribe en un búfer del llamador. Cuando el error
/// es `BuferChico`, `extra` trae lo que el núcleo dejó en `rdx` (el tamaño
/// necesario; en los canales, `(manijas << 32) | bytes`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorBufer {
    pub error: Error,
    pub extra: u64,
}

impl ErrorBufer {
    fn desde(error: Error, rdx: u64) -> ErrorBufer {
        ErrorBufer {
            error,
            extra: if error == Error::BuferChico { rdx } else { 0 },
        }
    }

    /// `true` si el búfer no alcanzó.
    pub const fn es_bufer_chico(&self) -> bool {
        matches!(self.error, Error::BuferChico)
    }

    /// Bytes necesarios cuando la llamada es de canal.
    pub const fn bytes_canal(&self) -> usize {
        (self.extra & 0xffff_ffff) as usize
    }

    /// Manijas necesarias cuando la llamada es de canal.
    pub const fn manijas_canal(&self) -> usize {
        (self.extra >> 32) as usize
    }
}

impl From<Error> for ErrorBufer {
    fn from(error: Error) -> ErrorBufer {
        ErrorBufer { error, extra: 0 }
    }
}

impl From<ErrorBufer> for Error {
    fn from(e: ErrorBufer) -> Error {
        e.error
    }
}

// ---------------------------------------------------------------------------
// La instrucción `syscall`
// ---------------------------------------------------------------------------

/// Llamada sin argumentos.
///
/// # Seguridad
/// Quien llama responde de que la llamada, con estos argumentos, no rompe las
/// garantías de Rust (punteros válidos durante la llamada, direcciones y
/// código del propio proceso que no se invalidan).
#[inline(always)]
pub unsafe fn syscall0(numero: Llamada) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: la convención de llamada del núcleo conserva todos los
    // registros salvo rax, rdx, rcx y r11, que se declaran como salidas.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            lateout("rdx") rdx,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con un argumento. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall1(numero: Llamada, a0: u64) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall0`; `rdi` solo se lee.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            lateout("rdx") rdx,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con dos argumentos. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall2(numero: Llamada, a0: u64, a1: u64) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall0`; `rdi` y `rsi` solo se leen.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            in("rsi") a1,
            lateout("rdx") rdx,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con tres argumentos. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall3(numero: Llamada, a0: u64, a1: u64, a2: u64) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall0`; `rdx` entra como argumento y sale como segundo valor.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            in("rsi") a1,
            inlateout("rdx") a2 => rdx,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con cuatro argumentos. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall4(numero: Llamada, a0: u64, a1: u64, a2: u64, a3: u64) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall3`; `r10` solo se lee.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            in("rsi") a1,
            inlateout("rdx") a2 => rdx,
            in("r10") a3,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con cinco argumentos. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall5(numero: Llamada, a0: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall3`; `r10` y `r8` solo se leen.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            in("rsi") a1,
            inlateout("rdx") a2 => rdx,
            in("r10") a3,
            in("r8") a4,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Llamada con seis argumentos. Ver `syscall0`.
///
/// # Seguridad
/// Igual que `syscall0`.
#[inline(always)]
pub unsafe fn syscall6(
    numero: Llamada,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> Retorno {
    let rax: u64;
    let rdx: u64;
    // SEGURIDAD: ver `syscall3`; `r10`, `r8` y `r9` solo se leen.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") numero.numero() => rax,
            in("rdi") a0,
            in("rsi") a1,
            inlateout("rdx") a2 => rdx,
            in("r10") a3,
            in("r8") a4,
            in("r9") a5,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    Retorno {
        rax: rax as i64,
        rdx,
    }
}

/// Atajo interno: elige `syscallN` según la cantidad de argumentos.
macro_rules! sys {
    ($l:expr) => {
        // SEGURIDAD: las funciones tipadas de este módulo solo pasan punteros
        // sacados de referencias o slices vivos durante la llamada, con el
        // largo de lo apuntado; las que no pueden garantizarlo son `unsafe fn`.
        unsafe { syscall0($l) }
    };
    ($l:expr, $a:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall1($l, $a) }
    };
    ($l:expr, $a:expr, $b:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall2($l, $a, $b) }
    };
    ($l:expr, $a:expr, $b:expr, $c:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall3($l, $a, $b, $c) }
    };
    ($l:expr, $a:expr, $b:expr, $c:expr, $d:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall4($l, $a, $b, $c, $d) }
    };
    ($l:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall5($l, $a, $b, $c, $d, $e) }
    };
    ($l:expr, $a:expr, $b:expr, $c:expr, $d:expr, $e:expr, $f:expr) => {
        // SEGURIDAD: ver el primer brazo.
        unsafe { syscall6($l, $a, $b, $c, $d, $e, $f) }
    };
}

/// Dirección de un valor como argumento de llamada.
fn dir<T>(p: &T) -> u64 {
    p as *const T as u64
}

/// Dirección de un valor mutable como argumento de llamada.
fn dir_mut<T>(p: &mut T) -> u64 {
    p as *mut T as u64
}

/// Dirección de un slice como argumento de llamada.
fn dir_s<T>(s: &[T]) -> u64 {
    s.as_ptr() as u64
}

/// Dirección de un slice mutable como argumento de llamada.
fn dir_s_mut<T>(s: &mut [T]) -> u64 {
    s.as_mut_ptr() as u64
}

// ---------------------------------------------------------------------------
// Manijas y objetos
// ---------------------------------------------------------------------------

/// Cierra una manija.
pub fn manija_cerrar(manija: Bruta) -> Result<(), Error> {
    sys!(Llamada::ManijaCerrar, manija as u64).nada()
}

/// Duplica una manija con los derechos pedidos (`derechos::MISMOS` = los mismos).
pub fn manija_duplicar(manija: Bruta, derechos: u32) -> Result<Bruta, Error> {
    sys!(Llamada::ManijaDuplicar, manija as u64, derechos as u64).manija()
}

/// Reemplaza una manija por otra con los derechos pedidos; cierra la original.
pub fn manija_reemplazar(manija: Bruta, derechos: u32) -> Result<Bruta, Error> {
    sys!(Llamada::ManijaReemplazar, manija as u64, derechos as u64).manija()
}

/// Tipo, derechos e identificadores de una manija.
pub fn manija_info(manija: Bruta) -> Result<InfoManija, Error> {
    let mut info = MaybeUninit::<InfoManija>::uninit();
    sys!(Llamada::ManijaInfo, manija as u64, info.as_mut_ptr() as u64).nada()?;
    // SEGURIDAD: con éxito el núcleo escribió la estructura completa.
    Ok(unsafe { info.assume_init() })
}

/// Espera a que alguna de las señales esté activa; devuelve las observadas.
pub fn objeto_esperar(manija: Bruta, senales: u32, plazo: Instante) -> Result<u32, Error> {
    let v = sys!(
        Llamada::ObjetoEsperar,
        manija as u64,
        senales as u64,
        plazo as u64
    )
    .valor()?;
    Ok(v as u32)
}

/// Espera sobre varios objetos; devuelve el índice del primero satisfecho. Cada
/// elemento recibe en `observadas` sus señales.
pub fn objeto_esperar_varios(
    elementos: &mut [ElementoEspera],
    plazo: Instante,
) -> Result<usize, Error> {
    sys!(
        Llamada::ObjetoEsperarVarios,
        dir_s_mut(elementos),
        elementos.len() as u64,
        plazo as u64
    )
    .tamano()
}

/// Espera asíncrona: al cumplirse se encola un `Paquete` en el puerto.
pub fn objeto_esperar_asincrono(
    objeto: Bruta,
    puerto: Bruta,
    clave: u64,
    senales: u32,
    modo: u32,
) -> Result<(), Error> {
    sys!(
        Llamada::ObjetoEsperarAsincrono,
        objeto as u64,
        puerto as u64,
        clave,
        senales as u64,
        modo as u64
    )
    .nada()
}

/// Cancela las esperas asíncronas con esa clave en el puerto.
pub fn objeto_cancelar_espera(puerto: Bruta, clave: u64) -> Result<(), Error> {
    sys!(Llamada::ObjetoCancelarEspera, puerto as u64, clave).nada()
}

/// Cambia señales de usuario de un objeto.
pub fn objeto_senalar(manija: Bruta, limpiar: u32, poner: u32) -> Result<(), Error> {
    sys!(
        Llamada::ObjetoSenalar,
        manija as u64,
        limpiar as u64,
        poner as u64
    )
    .nada()
}

/// Cambia señales de usuario del otro extremo de un par.
pub fn objeto_senalar_par(manija: Bruta, limpiar: u32, poner: u32) -> Result<(), Error> {
    sys!(
        Llamada::ObjetoSenalarPar,
        manija as u64,
        limpiar as u64,
        poner as u64
    )
    .nada()
}

/// Lee una propiedad (ver `interfaz::propiedad`); devuelve los bytes escritos.
pub fn objeto_leer_propiedad(
    manija: Bruta,
    propiedad: u32,
    destino: &mut [u8],
) -> Result<usize, Error> {
    sys!(
        Llamada::ObjetoLeerPropiedad,
        manija as u64,
        propiedad as u64,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .tamano()
}

/// Escribe una propiedad.
pub fn objeto_escribir_propiedad(manija: Bruta, propiedad: u32, valor: &[u8]) -> Result<(), Error> {
    sys!(
        Llamada::ObjetoEscribirPropiedad,
        manija as u64,
        propiedad as u64,
        dir_s(valor),
        valor.len() as u64
    )
    .nada()
}

// ---------------------------------------------------------------------------
// Consola, registro y azar
// ---------------------------------------------------------------------------

/// Escribe en la consola del núcleo y en su registro.
pub fn consola_escribir(texto: &str) -> Result<(), Error> {
    sys!(
        Llamada::ConsolaEscribir,
        texto.as_ptr() as u64,
        texto.len() as u64
    )
    .nada()
}

/// Columnas y filas de la consola del núcleo donde corre el texto.
pub fn consola_info() -> Result<(u32, u32), Error> {
    let (columnas, filas) = sys!(Llamada::ConsolaInfo).par()?;
    let corto = |v: u64| u32::try_from(v).map_err(|_| Error::Interno);
    Ok((corto(columnas)?, corto(filas)?))
}

/// Anota en la grabación de mediciones; `false` si no se está grabando.
pub fn medicion_anotar(clave: u32, valor: u64, bytes: &[u8]) -> Result<bool, Error> {
    Ok(sys!(Llamada::MedicionAnotar, u64::from(clave), valor, bytes.as_ptr() as u64, bytes.len() as u64).valor()? == 1)
}

/// Saca registros de una CPU: los bytes escritos y los registros perdidos.
pub fn medicion_leer(recurso: u32, cpu: u32, destino: &mut [u8]) -> Result<(usize, u64), Error> {
    let r = sys!(Llamada::MedicionLeer, u64::from(recurso), u64::from(cpu), destino.as_mut_ptr() as u64, destino.len() as u64);
    let (bytes, perdidos) = r.par()?;
    Ok((usize::try_from(bytes).map_err(|_| Error::Interno)?, perdidos))
}

/// Enciende, apaga o suelta la grabación (`comun::medicion::orden`). Da su número, o 0
/// si queda apagada.
pub fn medicion_encender(recurso: u32, que: u32) -> Result<u32, Error> {
    let sesion = sys!(Llamada::MedicionEncender, u64::from(recurso), u64::from(que)).valor()?;
    u32::try_from(sesion).map_err(|_| Error::Interno)
}

/// Las cuentas del núcleo (`comun::medicion::cuenta`): veces y ns de cada lugar.
pub fn medicion_llamadas(recurso: u32, destino: &mut [[u64; 2]]) -> Result<usize, Error> {
    sys!(Llamada::MedicionLlamadas, u64::from(recurso), destino.as_mut_ptr() as u64, destino.len() as u64).tamano()
}

/// Lee el registro del núcleo desde una secuencia. Devuelve los bytes leídos y
/// la siguiente secuencia.
pub fn registro_leer(
    recurso: Bruta,
    desde_secuencia: u64,
    destino: &mut [u8],
) -> Result<(usize, u64), Error> {
    let (n, siguiente) = sys!(
        Llamada::RegistroLeer,
        recurso as u64,
        desde_secuencia,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .par()?;
    Ok((usize::try_from(n).map_err(|_| Error::Interno)?, siguiente))
}

/// Llena el búfer con bytes del generador aleatorio criptográfico del núcleo.
pub fn azar_obtener(destino: &mut [u8]) -> Result<(), Error> {
    sys!(
        Llamada::AzarObtener,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .nada()
}

/// `Anfitrion`: ver `interfaz::operacion_anfitrion`.
///
/// # Seguridad
/// En las operaciones que toman un puntero, `a` o `b` apuntan a memoria viva del
/// tamaño que esa operación usa, y escribible si la escribe.
pub unsafe fn anfitrion(recurso: Bruta, operacion: u64, a: u64, b: u64, c: u64) -> Result<u64, Error> {
    sys!(Llamada::Anfitrion, recurso as u64, operacion, a, b, c).valor()
}

/// `AnfitrionObjetos`: ver `interfaz::objetos_anfitrion`. Las manijas que da
/// quedan en `manijas`.
pub fn anfitrion_objetos(recurso: Bruta, operacion: u64, a: u64, manijas: &mut [u32; 4]) -> Result<u64, Error> {
    sys!(Llamada::AnfitrionObjetos, recurso as u64, operacion, a, dir_mut(manijas)).valor()
}

/// Agrega entropía al generador del núcleo.
pub fn azar_agregar(datos: &[u8]) -> Result<(), Error> {
    sys!(Llamada::AzarAgregar, dir_s(datos), datos.len() as u64).nada()
}

// ---------------------------------------------------------------------------
// Tiempo
// ---------------------------------------------------------------------------

/// Nanosegundos monotónicos desde el arranque.
pub fn reloj_monotonico() -> Result<Instante, Error> {
    Ok(sys!(Llamada::RelojMonotonico).valor()? as Instante)
}

/// Nanosegundos desde 1970-01-01 00:00:00 UTC.
pub fn reloj_pared() -> Result<i64, Error> {
    Ok(sys!(Llamada::RelojPared).valor()? as i64)
}

/// Fija la hora de pared.
pub fn reloj_pared_fijar(recurso: Bruta, nanosegundos_desde_1970: i64) -> Result<(), Error> {
    sys!(
        Llamada::RelojParedFijar,
        recurso as u64,
        nanosegundos_desde_1970 as u64
    )
    .nada()
}

/// Corrige la velocidad del reloj de pared en partes por mil millones.
pub fn reloj_pared_ajustar(recurso: Bruta, ppb: i64) -> Result<(), Error> {
    sys!(Llamada::RelojParedAjustar, recurso as u64, ppb as u64).nada()
}

/// Escribe la hora de pared en el RTC.
pub fn reloj_pared_guardar(recurso: Bruta) -> Result<(), Error> {
    sys!(Llamada::RelojParedGuardar, recurso as u64).nada()
}

/// Duerme hasta el plazo (instante monotónico absoluto).
pub fn dormir(plazo: Instante) -> Result<(), Error> {
    sys!(Llamada::Dormir, plazo as u64).nada()
}

/// Crea un temporizador. Con `TEMPORIZADOR_AVISA`, cada vencimiento envía el
/// aviso `numero_aviso` al hilo `hilo` (manija con derecho `AVISAR`).
pub fn temporizador_crear(opciones: u32, hilo: Bruta, numero_aviso: u32) -> Result<Bruta, Error> {
    sys!(
        Llamada::TemporizadorCrear,
        opciones as u64,
        hilo as u64,
        numero_aviso as u64
    )
    .manija()
}

/// Arma el temporizador para el plazo, con holgura en nanosegundos.
pub fn temporizador_armar(
    temporizador: Bruta,
    plazo: Instante,
    holgura_ns: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::TemporizadorArmar,
        temporizador as u64,
        plazo as u64,
        holgura_ns
    )
    .nada()
}

/// Cancela el temporizador.
pub fn temporizador_cancelar(temporizador: Bruta) -> Result<(), Error> {
    sys!(Llamada::TemporizadorCancelar, temporizador as u64).nada()
}

/// Dirección de la página de tiempo de este proceso y manija de memoria de
/// solo lectura con esa página.
pub fn pagina_tiempo() -> Result<(usize, Bruta), Error> {
    let (direccion, manija) = sys!(Llamada::PaginaTiempo).par()?;
    Ok((
        usize::try_from(direccion).map_err(|_| Error::Interno)?,
        Bruta::try_from(manija).map_err(|_| Error::Interno)?,
    ))
}

// ---------------------------------------------------------------------------
// Procesos, hilos y grupos
// ---------------------------------------------------------------------------

/// Crea un proceso en un grupo. Devuelve su manija y la de su espacio raíz.
pub fn proceso_crear(
    grupo: Bruta,
    argumentos: &ArgumentosProceso,
) -> Result<(Bruta, Bruta), Error> {
    let (proceso, espacio) = sys!(Llamada::ProcesoCrear, grupo as u64, dir(argumentos)).par()?;
    Ok((
        Bruta::try_from(proceso).map_err(|_| Error::Interno)?,
        Bruta::try_from(espacio).map_err(|_| Error::Interno)?,
    ))
}

/// Arranca el primer hilo de un proceso recién creado.
pub fn proceso_iniciar(
    proceso: Bruta,
    hilo: Bruta,
    entrada: u64,
    pila: u64,
    arg0: u64,
    arg1: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::ProcesoIniciar,
        proceso as u64,
        hilo as u64,
        entrada,
        pila,
        arg0,
        arg1
    )
    .nada()
}

/// Termina el proceso actual. No vuelve.
pub fn proceso_salir(codigo: i64) -> ! {
    // SEGURIDAD: `ProcesoSalir` no recibe punteros y no vuelve.
    unsafe {
        syscall1(Llamada::ProcesoSalir, codigo as u64);
    }
    // El núcleo no vuelve de esta llamada; si lo hiciera, no hay nada más que hacer.
    loop {
        core::hint::spin_loop();
    }
}

/// Termina otro proceso.
pub fn proceso_terminar(proceso: Bruta, codigo: i64) -> Result<(), Error> {
    sys!(Llamada::ProcesoTerminar, proceso as u64, codigo as u64).nada()
}

/// Lee memoria de otro proceso (derecho `DEPURAR`). Devuelve los bytes leídos.
pub fn proceso_leer_memoria(
    proceso: Bruta,
    direccion: u64,
    destino: &mut [u8],
) -> Result<usize, Error> {
    sys!(
        Llamada::ProcesoLeerMemoria,
        proceso as u64,
        direccion,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .tamano()
}

/// Escribe memoria de otro proceso (derecho `DEPURAR`). Devuelve los bytes escritos.
pub fn proceso_escribir_memoria(
    proceso: Bruta,
    direccion: u64,
    datos: &[u8],
) -> Result<usize, Error> {
    sys!(
        Llamada::ProcesoEscribirMemoria,
        proceso as u64,
        direccion,
        dir_s(datos),
        datos.len() as u64
    )
    .tamano()
}

/// Registra el ELF del programa para traducir direcciones a nombres en sus fallos.
pub fn proceso_simbolos(
    proceso: Bruta,
    memoria: Bruta,
    desplazamiento: u64,
    largo: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::ProcesoSimbolos,
        proceso as u64,
        memoria as u64,
        desplazamiento,
        largo
    )
    .nada()
}

/// Canal de excepciones de un proceso (`EXCEPCIONES_DEPURADOR` en `opciones`
/// toma el canal de depurador).
pub fn proceso_canal_excepciones(proceso: Bruta, opciones: u32) -> Result<Bruta, Error> {
    sys!(
        Llamada::ProcesoCanalExcepciones,
        proceso as u64,
        opciones as u64
    )
    .manija()
}

/// Información de un proceso.
pub fn proceso_info(proceso: Bruta) -> Result<InfoProceso, Error> {
    let mut info = InfoProceso::default();
    sys!(Llamada::ProcesoInfo, proceso as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Crea un hilo (sin arrancar) en un proceso.
pub fn hilo_crear(proceso: Bruta, nombre: &str) -> Result<Bruta, Error> {
    sys!(
        Llamada::HiloCrear,
        proceso as u64,
        nombre.as_ptr() as u64,
        nombre.len() as u64
    )
    .manija()
}

/// Arranca un hilo en `entrada` con `rdi = arg0`, `rsi = arg1` y la pila dada.
///
/// # Seguridad
/// `entrada` debe ser una `extern "C" fn(u64, u64) -> !` válida del proceso
/// (o del proceso del hilo) y `pila` el extremo alto de una pila mapeada,
/// escribible y de uso exclusivo del hilo.
pub unsafe fn hilo_iniciar(
    hilo: Bruta,
    entrada: u64,
    pila: u64,
    arg0: u64,
    arg1: u64,
) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe { syscall5(Llamada::HiloIniciar, hilo as u64, entrada, pila, arg0, arg1) }.nada()
}

/// Termina el hilo actual. No vuelve.
pub fn hilo_salir() -> ! {
    // SEGURIDAD: `HiloSalir` no recibe punteros y no vuelve.
    unsafe {
        syscall0(Llamada::HiloSalir);
    }
    // El núcleo no vuelve de esta llamada; si lo hiciera, no hay nada más que hacer.
    loop {
        core::hint::spin_loop();
    }
}

/// Cede el procesador.
pub fn hilo_ceder() -> Result<(), Error> {
    sys!(Llamada::HiloCeder).nada()
}

/// Cambia la clase de planificación y su valor.
pub fn hilo_prioridad(hilo: Bruta, clase: ClasePlanificacion, valor: i32) -> Result<(), Error> {
    sys!(
        Llamada::HiloPrioridad,
        hilo as u64,
        clase as u32 as u64,
        valor as i64 as u64
    )
    .nada()
}

/// Fija la afinidad de CPU: bit n de la máscara = CPU n. El largo que recibe
/// el núcleo es el de la máscara en bytes.
pub fn hilo_afinidad(hilo: Bruta, mascara: &[u64]) -> Result<(), Error> {
    sys!(
        Llamada::HiloAfinidad,
        hilo as u64,
        dir_s(mascara),
        core::mem::size_of_val(mascara) as u64
    )
    .nada()
}

/// Lee un tipo de estado (`ESTADO_*`) de un hilo suspendido o detenido.
pub fn hilo_leer_estado(hilo: Bruta, tipo_estado: u32, destino: &mut [u8]) -> Result<(), Error> {
    sys!(
        Llamada::HiloLeerEstado,
        hilo as u64,
        tipo_estado as u64,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .nada()
}

/// Escribe un tipo de estado (`ESTADO_*`) de un hilo suspendido o detenido.
pub fn hilo_escribir_estado(hilo: Bruta, tipo_estado: u32, origen: &[u8]) -> Result<(), Error> {
    sys!(
        Llamada::HiloEscribirEstado,
        hilo as u64,
        tipo_estado as u64,
        dir_s(origen),
        origen.len() as u64
    )
    .nada()
}

/// Suspende un hilo mientras exista la manija devuelta.
pub fn hilo_suspender(hilo: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::HiloSuspender, hilo as u64).manija()
}

/// Información de un hilo.
pub fn hilo_info(hilo: Bruta) -> Result<InfoHilo, Error> {
    let mut info = InfoHilo::default();
    sys!(Llamada::HiloInfo, hilo as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Manija nueva del hilo actual, con todos los derechos.
pub fn hilo_actual() -> Result<Bruta, Error> {
    sys!(Llamada::HiloActual).manija()
}

/// Manija nueva del proceso actual.
pub fn proceso_actual() -> Result<Bruta, Error> {
    sys!(Llamada::ProcesoActual).manija()
}

/// Canal de excepciones de un hilo.
pub fn hilo_canal_excepciones(hilo: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::HiloCanalExcepciones, hilo as u64).manija()
}

/// Crea un grupo dentro de otro.
pub fn grupo_crear(padre: Bruta, opciones: u32) -> Result<Bruta, Error> {
    sys!(Llamada::GrupoCrear, padre as u64, opciones as u64).manija()
}

/// Cambia un límite del grupo (ver `interfaz::limite`).
pub fn grupo_limite(grupo: Bruta, limite: u32, valor: u64) -> Result<(), Error> {
    sys!(Llamada::GrupoLimite, grupo as u64, limite as u64, valor).nada()
}

/// Termina todos los procesos del grupo y de sus hijos.
pub fn grupo_terminar(grupo: Bruta, codigo: i64) -> Result<(), Error> {
    sys!(Llamada::GrupoTerminar, grupo as u64, codigo as u64).nada()
}

/// Información de un grupo.
pub fn grupo_info(grupo: Bruta) -> Result<InfoGrupo, Error> {
    let mut info = InfoGrupo::default();
    sys!(Llamada::GrupoInfo, grupo as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Canal de excepciones de los procesos de un grupo.
pub fn grupo_canal_excepciones(grupo: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::GrupoCanalExcepciones, grupo as u64).manija()
}

// ---------------------------------------------------------------------------
// Avisos asíncronos y modo huésped
// ---------------------------------------------------------------------------

/// Instala (o con `entrada == 0`, quita) el manejador de avisos del hilo actual.
///
/// # Seguridad
/// `entrada` debe ser código que cumpla el contrato de entrega de avisos
/// (recibe `*mut MarcoAviso` en `rdi` y termina con `AvisoVolver`), y la pila
/// alterna, si se da, una región mapeada y escribible de `tamano_pila` bytes
/// que siga mapeada mientras el manejador esté instalado.
pub unsafe fn aviso_configurar(
    entrada: u64,
    pila_alterna: u64,
    tamano_pila: u64,
) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe { syscall3(Llamada::AvisoConfigurar, entrada, pila_alterna, tamano_pila) }.nada()
}

/// Bloquea y desbloquea avisos; devuelve la máscara anterior.
pub fn aviso_mascara(bloquear: u64, desbloquear: u64) -> Result<u64, Error> {
    sys!(Llamada::AvisoMascara, bloquear, desbloquear).par().map(|(_, mascara)| mascara)
}

/// Envía un aviso a un hilo (derecho `AVISAR`).
pub fn aviso_enviar(hilo: Bruta, numero: u32, dato: u64) -> Result<(), Error> {
    sys!(Llamada::AvisoEnviar, hilo as u64, numero as u64, dato).nada()
}

/// Envía un aviso a un proceso; lo recibe un hilo que no lo bloquee.
pub fn aviso_enviar_proceso(proceso: Bruta, numero: u32, dato: u64) -> Result<(), Error> {
    sys!(
        Llamada::AvisoEnviarProceso,
        proceso as u64,
        numero as u64,
        dato
    )
    .nada()
}

/// Restaura el estado guardado en el marco y continúa allí. No vuelve.
///
/// # Seguridad
/// `marco` debe ser el marco que el núcleo entregó al manejador actual (con
/// los registros guardados, quizá modificados con cuidado).
pub unsafe fn aviso_volver(marco: *mut MarcoAviso) -> ! {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe {
        syscall1(Llamada::AvisoVolver, marco as u64);
    }
    // El núcleo no vuelve de esta llamada; si lo hiciera, no hay nada más que hacer.
    loop {
        core::hint::spin_loop();
    }
}

/// Máscara de avisos pendientes del hilo actual.
pub fn aviso_pendientes() -> Result<u64, Error> {
    sys!(Llamada::AvisoPendientes).par().map(|(_, mascara)| mascara)
}

/// Entra en modo huésped con los registros del estado. Al salir devuelve el
/// motivo y el estado del huésped queda en `estado`.
pub fn huesped_entrar(estado: &mut EstadoHuesped, opciones: u32) -> Result<SalidaHuesped, Error> {
    let v = sys!(Llamada::HuespedEntrar, dir_mut(estado), opciones as u64).valor()?;
    match v {
        0 => Ok(SalidaHuesped::Llamada),
        1 => Ok(SalidaHuesped::Excepcion),
        2 => Ok(SalidaHuesped::Aviso),
        3 => Ok(SalidaHuesped::Expulsado),
        _ => Err(Error::Interno),
    }
}

/// Obliga a un hilo en modo huésped a salir.
pub fn huesped_expulsar(hilo: Bruta) -> Result<(), Error> {
    sys!(Llamada::HuespedExpulsar, hilo as u64).nada()
}

/// Consume el aviso pendiente de menor número dentro de la máscara. Devuelve
/// su número y su dato; `NoEncontrado` si no hay.
pub fn aviso_tomar(mascara: u64) -> Result<(u32, u64), Error> {
    let (numero, dato) = sys!(Llamada::AvisoTomar, mascara).par()?;
    Ok((numero as u32, dato))
}

/// Registra un rango de código con un reparo para fallos de página sin resolver.
/// `reparo == 0` quita el rango.
///
/// # Seguridad
/// `[inicio, fin)` y `reparo` deben ser código del proceso que tolere continuar
/// en `reparo` con `rax = -DireccionInvalida` desde cualquier instrucción del rango.
pub unsafe fn rango_reparo(inicio: u64, fin: u64, reparo: u64) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe { syscall3(Llamada::RangoReparo, inicio, fin, reparo) }.nada()
}

// ---------------------------------------------------------------------------
// Memoria
// ---------------------------------------------------------------------------

/// Crea un objeto de memoria anónima.
pub fn memoria_crear(tamano: u64, opciones: u32) -> Result<Bruta, Error> {
    sys!(Llamada::MemoriaCrear, tamano, opciones as u64).manija()
}

/// Lee de un objeto de memoria.
pub fn memoria_leer(memoria: Bruta, destino: &mut [u8], desplazamiento: u64) -> Result<(), Error> {
    sys!(
        Llamada::MemoriaLeer,
        memoria as u64,
        dir_s_mut(destino),
        desplazamiento,
        destino.len() as u64
    )
    .nada()
}

/// Escribe en un objeto de memoria.
pub fn memoria_escribir(memoria: Bruta, origen: &[u8], desplazamiento: u64) -> Result<(), Error> {
    sys!(
        Llamada::MemoriaEscribir,
        memoria as u64,
        dir_s(origen),
        desplazamiento,
        origen.len() as u64
    )
    .nada()
}

/// Tamaño de un objeto de memoria.
pub fn memoria_tamano(memoria: Bruta) -> Result<u64, Error> {
    sys!(Llamada::MemoriaTamano, memoria as u64).valor()
}

/// Bytes que ocupan las páginas de un rango de un objeto de memoria.
pub fn memoria_ocupada(memoria: Bruta, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
    sys!(Llamada::MemoriaOcupada, memoria as u64, desplazamiento, largo).valor()
}

/// Cambia el tamaño de un objeto de memoria redimensionable.
pub fn memoria_redimensionar(memoria: Bruta, tamano: u64) -> Result<(), Error> {
    sys!(Llamada::MemoriaRedimensionar, memoria as u64, tamano).nada()
}

/// Opera sobre un rango de un objeto de memoria.
pub fn memoria_operar(
    memoria: Bruta,
    operacion: OperacionMemoria,
    desplazamiento: u64,
    largo: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::MemoriaOperar,
        memoria as u64,
        operacion as u32 as u64,
        desplazamiento,
        largo
    )
    .nada()
}

/// Clona un rango de un objeto de memoria (`CLON_*`).
pub fn memoria_clonar(
    memoria: Bruta,
    opciones: u32,
    desplazamiento: u64,
    largo: u64,
) -> Result<Bruta, Error> {
    sys!(
        Llamada::MemoriaClonar,
        memoria as u64,
        opciones as u64,
        desplazamiento,
        largo
    )
    .manija()
}

/// Fija la política de caché de un objeto de memoria.
pub fn memoria_cache(memoria: Bruta, politica: Cache) -> Result<(), Error> {
    sys!(
        Llamada::MemoriaCache,
        memoria as u64,
        politica as u32 as u64
    )
    .nada()
}

/// Objeto de memoria sobre memoria física (MMIO, framebuffer).
pub fn memoria_fisica(recurso: Bruta, fisica: u64, largo: u64) -> Result<Bruta, Error> {
    sys!(Llamada::MemoriaFisica, recurso as u64, fisica, largo).manija()
}

/// Objeto de memoria físicamente contigua para un dominio DMA.
pub fn memoria_contigua(dominio: Bruta, largo: u64, opciones: u32) -> Result<Bruta, Error> {
    sys!(
        Llamada::MemoriaContigua,
        dominio as u64,
        largo,
        opciones as u64
    )
    .manija()
}

/// Mapea un rango de un objeto de memoria en un espacio. Devuelve la dirección.
///
/// # Seguridad
/// Si el espacio es el del propio proceso, el mapeo (sobre todo con
/// `mapeo::FIJA_REEMPLAZAR`) no debe pisar memoria que el programa use, y
/// quien lo use responde de respetar los permisos y el alias con otras
/// referencias.
pub unsafe fn espacio_mapear(
    espacio: Bruta,
    opciones: u32,
    desplazamiento_en_espacio: u64,
    memoria: Bruta,
    desplazamiento: u64,
    largo: u64,
) -> Result<usize, Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    let r = unsafe {
        syscall6(
            Llamada::EspacioMapear,
            espacio as u64,
            opciones as u64,
            desplazamiento_en_espacio,
            memoria as u64,
            desplazamiento,
            largo,
        )
    };
    r.tamano()
}

/// Desmapea un rango de un espacio.
///
/// # Seguridad
/// Si el espacio es el propio, nada vivo (referencias, pilas, código) puede
/// quedar apuntando al rango.
pub unsafe fn espacio_desmapear(espacio: Bruta, direccion: u64, largo: u64) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe { syscall3(Llamada::EspacioDesmapear, espacio as u64, direccion, largo) }.nada()
}

/// Cambia los permisos (`mapeo::LEER/ESCRIBIR/EJECUTAR`) de un rango.
///
/// # Seguridad
/// Si el espacio es el propio, los nuevos permisos deben ser compatibles con
/// lo que el programa hace con el rango (referencias, código en ejecución).
pub unsafe fn espacio_proteger(
    espacio: Bruta,
    direccion: u64,
    largo: u64,
    permisos: u32,
) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe {
        syscall4(
            Llamada::EspacioProteger,
            espacio as u64,
            direccion,
            largo,
            permisos as u64,
        )
    }
    .nada()
}

/// Opera sobre un rango de un espacio (descartar, bloquear, precargar…).
///
/// # Seguridad
/// Si el espacio es el propio, operaciones como `Descartar` o `Cero` destruyen
/// el contenido del rango: nada vivo puede depender de él.
pub unsafe fn espacio_operar(
    espacio: Bruta,
    operacion: OperacionMemoria,
    direccion: u64,
    largo: u64,
) -> Result<(), Error> {
    // SEGURIDAD: la exige quien llama (ver `# Seguridad`).
    unsafe {
        syscall4(
            Llamada::EspacioOperar,
            espacio as u64,
            operacion as u32 as u64,
            direccion,
            largo,
        )
    }
    .nada()
}

/// Región del espacio que contiene la dirección.
pub fn espacio_consultar(espacio: Bruta, direccion: u64) -> Result<InfoRegion, Error> {
    let mut info = InfoRegion::default();
    sys!(
        Llamada::EspacioConsultar,
        espacio as u64,
        direccion,
        dir_mut(&mut info)
    )
    .nada()?;
    Ok(info)
}

/// Bytes residentes de lo mapeado entre `direccion` y `direccion + largo`.
pub fn espacio_residentes(espacio: Bruta, direccion: u64, largo: u64) -> Result<u64, Error> {
    sys!(Llamada::EspacioResidentes, espacio as u64, direccion, largo).valor()
}

/// Crea un paginador.
pub fn paginador_crear(opciones: u32) -> Result<Bruta, Error> {
    sys!(Llamada::PaginadorCrear, opciones as u64).manija()
}

/// Crea un objeto de memoria cuyo contenido provee el paginador.
pub fn paginador_crear_memoria(
    paginador: Bruta,
    puerto: Bruta,
    clave: u64,
    tamano: u64,
    opciones: u32,
) -> Result<Bruta, Error> {
    sys!(
        Llamada::PaginadorCrearMemoria,
        paginador as u64,
        puerto as u64,
        clave,
        tamano,
        opciones as u64
    )
    .manija()
}

/// Entrega páginas a una memoria paginada, tomadas de una memoria fuente.
pub fn paginador_proveer(
    paginador: Bruta,
    memoria: Bruta,
    desplazamiento: u64,
    largo: u64,
    memoria_fuente: Bruta,
    desplazamiento_fuente: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::PaginadorProveer,
        paginador as u64,
        memoria as u64,
        desplazamiento,
        largo,
        memoria_fuente as u64,
        desplazamiento_fuente
    )
    .nada()
}

/// Operación del paginador sobre un rango de una memoria paginada.
pub fn paginador_operar(
    paginador: Bruta,
    memoria: Bruta,
    operacion: OperacionPaginador,
    desplazamiento: u64,
    largo: u64,
    dato: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::PaginadorOperar,
        paginador as u64,
        memoria as u64,
        operacion as u32 as u64,
        desplazamiento,
        largo,
        dato
    )
    .nada()
}

// ---------------------------------------------------------------------------
// Esperas rápidas sobre una dirección
// ---------------------------------------------------------------------------

/// Duerme si `*direccion == valor_esperado`. `dueno` es la manija del hilo que
/// tiene el candado (0 = ninguno) y activa la herencia de prioridad.
pub fn futex_esperar(
    direccion: &AtomicU32,
    valor_esperado: u32,
    plazo: Instante,
    dueno: Bruta,
) -> Result<(), Error> {
    sys!(
        Llamada::FutexEsperar,
        direccion as *const AtomicU32 as u64,
        valor_esperado as u64,
        plazo as u64,
        dueno as u64
    )
    .nada()
}

/// Despierta hasta `cantidad` hilos. Con `nuevo_dueno != 0` transfiere la
/// herencia de prioridad al hilo despertado. Devuelve los despertados.
pub fn futex_despertar(
    direccion: &AtomicU32,
    cantidad: u32,
    nuevo_dueno: Bruta,
) -> Result<usize, Error> {
    sys!(
        Llamada::FutexDespertar,
        direccion as *const AtomicU32 as u64,
        cantidad as u64,
        nuevo_dueno as u64
    )
    .tamano()
}

/// Despierta `despertar` hilos de `direccion` y mueve hasta `mover` a
/// `destino`, si `*direccion == valor_esperado`. Devuelve despertados + movidos.
pub fn futex_mover(
    direccion: &AtomicU32,
    despertar: u32,
    destino: &AtomicU32,
    mover: u32,
    valor_esperado: u32,
) -> Result<usize, Error> {
    sys!(
        Llamada::FutexMover,
        direccion as *const AtomicU32 as u64,
        despertar as u64,
        destino as *const AtomicU32 as u64,
        mover as u64,
        valor_esperado as u64
    )
    .tamano()
}

/// Marca la dirección como compartida entre procesos.
pub fn futex_compartido(direccion: &AtomicU32) -> Result<(), Error> {
    sys!(
        Llamada::FutexCompartido,
        direccion as *const AtomicU32 as u64
    )
    .nada()
}

// ---------------------------------------------------------------------------
// Canales, puertos y eventos
// ---------------------------------------------------------------------------

/// Crea un canal. Devuelve las manijas de sus dos extremos.
pub fn canal_crear() -> Result<(Bruta, Bruta), Error> {
    let (a, b) = sys!(Llamada::CanalCrear).par()?;
    Ok((
        Bruta::try_from(a).map_err(|_| Error::Interno)?,
        Bruta::try_from(b).map_err(|_| Error::Interno)?,
    ))
}

/// Escribe un mensaje con manijas. Las manijas se verifican todas antes de
/// enviar: o viajan todas o ninguna.
pub fn canal_escribir(
    canal: Bruta,
    bytes: &[u8],
    manijas: &[ManijaEnMensaje],
) -> Result<(), Error> {
    sys!(
        Llamada::CanalEscribir,
        canal as u64,
        dir_s(bytes),
        bytes.len() as u64,
        dir_s(manijas),
        manijas.len() as u64
    )
    .nada()
}

/// Lee un mensaje sin esperar. Devuelve los bytes y las manijas recibidos. Si
/// el búfer es chico, el error es `BuferChico` y trae lo necesario; el mensaje
/// no se consume. Sin mensajes, el error es `DebeEsperar`.
pub fn canal_leer(
    canal: Bruta,
    bytes: &mut [u8],
    manijas: &mut [ManijaEnMensaje],
) -> Result<(usize, usize), ErrorBufer> {
    let r = sys!(
        Llamada::CanalLeer,
        canal as u64,
        dir_s_mut(bytes),
        bytes.len() as u64,
        dir_s_mut(manijas),
        manijas.len() as u64
    );
    match r.par() {
        Ok((b, m)) => Ok((b as usize, m as usize)),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Lo que el núcleo escribió en los búferes de un mensaje: los primeros
/// `escritos.0` bytes y las primeras `escritos.1` manijas.
fn recibido<'a>(
    bytes: &'a [MaybeUninit<u8>],
    manijas: &'a [MaybeUninit<ManijaEnMensaje>],
    escritos: (u64, u64),
) -> Result<(&'a [u8], &'a [ManijaEnMensaje]), ErrorBufer> {
    let bytes = bytes.get(..escritos.0 as usize).ok_or(Error::Interno)?;
    let manijas = manijas.get(..escritos.1 as usize).ok_or(Error::Interno)?;
    // SEGURIDAD: el núcleo acaba de escribir esos bytes y esas manijas, desde
    // el comienzo de cada búfer; `MaybeUninit<T>` se representa igual que `T`.
    Ok(unsafe {
        (
            &*(bytes as *const [MaybeUninit<u8>] as *const [u8]),
            &*(manijas as *const [MaybeUninit<ManijaEnMensaje>] as *const [ManijaEnMensaje]),
        )
    })
}

/// Como `canal_leer`, en búferes sin iniciar; devuelve lo recibido.
pub(crate) fn canal_leer_en<'a>(
    canal: Bruta,
    bytes: &'a mut [MaybeUninit<u8>],
    manijas: &'a mut [MaybeUninit<ManijaEnMensaje>],
) -> Result<(&'a [u8], &'a [ManijaEnMensaje]), ErrorBufer> {
    let r = sys!(
        Llamada::CanalLeer,
        canal as u64,
        dir_s_mut(bytes),
        bytes.len() as u64,
        dir_s_mut(manijas),
        manijas.len() as u64
    );
    match r.par() {
        Ok(escritos) => recibido(bytes, manijas, escritos),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Como `canal_llamar`, con la respuesta en búferes sin iniciar; devuelve lo
/// recibido.
pub(crate) fn canal_llamar_en<'a>(
    canal: Bruta,
    bytes_envio: &[u8],
    manijas_envio: &[ManijaEnMensaje],
    bytes_recibo: &'a mut [MaybeUninit<u8>],
    manijas_recibo: &'a mut [MaybeUninit<ManijaEnMensaje>],
    plazo: Instante,
) -> Result<(&'a [u8], &'a [ManijaEnMensaje]), ErrorBufer> {
    let argumentos = LlamadaCanal {
        bytes_envio: dir_s(bytes_envio),
        manijas_envio: dir_s(manijas_envio),
        bytes_recibo: dir_s_mut(bytes_recibo),
        manijas_recibo: dir_s_mut(manijas_recibo),
        largo_envio: bytes_envio.len() as u32,
        cantidad_manijas_envio: manijas_envio.len() as u32,
        capacidad_recibo: bytes_recibo.len() as u32,
        capacidad_manijas_recibo: manijas_recibo.len() as u32,
    };
    let r = sys!(
        Llamada::CanalLlamar,
        canal as u64,
        dir(&argumentos),
        plazo as u64
    );
    match r.par() {
        Ok(escritos) => recibido(bytes_recibo, manijas_recibo, escritos),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Escribe y espera la respuesta con el mismo identificador de transacción.
/// Los primeros 4 bytes de cada mensaje son el identificador (lo pone el
/// núcleo al enviar). Devuelve los bytes y las manijas recibidos.
pub fn canal_llamar(
    canal: Bruta,
    bytes_envio: &[u8],
    manijas_envio: &[ManijaEnMensaje],
    bytes_recibo: &mut [u8],
    manijas_recibo: &mut [ManijaEnMensaje],
    plazo: Instante,
) -> Result<(usize, usize), ErrorBufer> {
    let argumentos = LlamadaCanal {
        bytes_envio: dir_s(bytes_envio),
        manijas_envio: dir_s(manijas_envio),
        bytes_recibo: dir_s_mut(bytes_recibo),
        manijas_recibo: dir_s_mut(manijas_recibo),
        largo_envio: bytes_envio.len() as u32,
        cantidad_manijas_envio: manijas_envio.len() as u32,
        capacidad_recibo: bytes_recibo.len() as u32,
        capacidad_manijas_recibo: manijas_recibo.len() as u32,
    };
    let r = sys!(
        Llamada::CanalLlamar,
        canal as u64,
        dir(&argumentos),
        plazo as u64
    );
    match r.par() {
        Ok((b, m)) => Ok((b as usize, m as usize)),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Crea un puerto.
pub fn puerto_crear(opciones: u32) -> Result<Bruta, Error> {
    sys!(Llamada::PuertoCrear, opciones as u64).manija()
}

/// Espera paquetes; devuelve cuántos llegaron (al menos 1).
pub fn puerto_esperar(
    puerto: Bruta,
    paquetes: &mut [Paquete],
    plazo: Instante,
) -> Result<usize, Error> {
    sys!(
        Llamada::PuertoEsperar,
        puerto as u64,
        dir_s_mut(paquetes),
        paquetes.len() as u64,
        plazo as u64
    )
    .tamano()
}

/// Encola un paquete de usuario.
pub fn puerto_encolar(puerto: Bruta, paquete: &Paquete) -> Result<(), Error> {
    sys!(Llamada::PuertoEncolar, puerto as u64, dir(paquete)).nada()
}

/// Crea un evento.
pub fn evento_crear() -> Result<Bruta, Error> {
    sys!(Llamada::EventoCrear).manija()
}

/// Crea un par de eventos.
pub fn par_eventos_crear() -> Result<(Bruta, Bruta), Error> {
    let (a, b) = sys!(Llamada::ParEventosCrear).par()?;
    Ok((
        Bruta::try_from(a).map_err(|_| Error::Interno)?,
        Bruta::try_from(b).map_err(|_| Error::Interno)?,
    ))
}

// ---------------------------------------------------------------------------
// Aparatos y plataforma
// ---------------------------------------------------------------------------

/// Enumera los aparatos PCI por índice.
pub fn aparato_enumerar(recurso: Bruta, indice: u32) -> Result<InfoAparato, Error> {
    let mut info = InfoAparato::default();
    sys!(
        Llamada::AparatoEnumerar,
        recurso as u64,
        indice as u64,
        dir_mut(&mut info)
    )
    .nada()?;
    Ok(info)
}

/// Consulta o manda una ranura (`operacion_ranura::*`). `clave` es el índice en
/// `ENUMERAR` y `InfoRanura::direccion` en las demás.
pub fn aparato_ranura(recurso: Bruta, operacion: u32, clave: u32, plazo: Instante, opciones: u64) -> Result<InfoRanura, Error> {
    let mut info = InfoRanura::default();
    sys!(
        Llamada::AparatoRanura,
        recurso as u64,
        operacion as u64,
        clave as u64,
        dir_mut(&mut info),
        plazo as u64,
        opciones
    )
    .nada()?;
    Ok(info)
}

/// Consulta (`tamano` = 0) o cambia el tamaño de un BAR redimensionable.
pub fn aparato_bar_tamano(recurso: Bruta, direccion: u32, bar: u32, tamano: u64) -> Result<InfoBarRedimensionable, Error> {
    let mut info = InfoBarRedimensionable::default();
    sys!(Llamada::AparatoBarTamano, recurso as u64, direccion as u64, bar as u64, tamano, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Consulta (`CONSULTAR_VIRTUALES`) o cambia cuántas funciones virtuales tiene
/// una función física.
pub fn aparato_virtuales(recurso: Bruta, direccion: u32, cantidad: u64) -> Result<InfoFuncionesVirtuales, Error> {
    let mut info = InfoFuncionesVirtuales::default();
    sys!(Llamada::AparatoVirtuales, recurso as u64, direccion as u64, cantidad, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Obtiene un aparato en exclusiva. `direccion` = segmento << 16 | bus << 8 | dispositivo << 3 | función.
pub fn aparato_obtener(recurso: Bruta, direccion: u32) -> Result<Bruta, Error> {
    sys!(Llamada::AparatoObtener, recurso as u64, direccion as u64).manija()
}

/// Lee el espacio de configuración (`ancho` en bytes: 1, 2 o 4).
pub fn aparato_config_leer(aparato: Bruta, desplazamiento: u32, ancho: u32) -> Result<u64, Error> {
    sys!(
        Llamada::AparatoConfigLeer,
        aparato as u64,
        desplazamiento as u64,
        ancho as u64
    )
    .valor()
}

/// Escribe el espacio de configuración.
pub fn aparato_config_escribir(
    aparato: Bruta,
    desplazamiento: u32,
    ancho: u32,
    valor: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::AparatoConfigEscribir,
        aparato as u64,
        desplazamiento as u64,
        ancho as u64,
        valor
    )
    .nada()
}

/// Memoria MMIO de un BAR y su tamaño. Para un BAR de puertos E/S habilita los
/// puertos al proceso y devuelve la manija 0.
pub fn aparato_bar(aparato: Bruta, numero_bar: u32) -> Result<(Bruta, u64), Error> {
    let (manija, tamano) = sys!(Llamada::AparatoBar, aparato as u64, numero_bar as u64).par()?;
    Ok((Bruta::try_from(manija).map_err(|_| Error::Interno)?, tamano))
}

/// Interrupción de un aparato.
pub fn aparato_interrupcion(
    aparato: Bruta,
    modo: ModoInterrupcion,
    indice: u32,
) -> Result<Bruta, Error> {
    sys!(
        Llamada::AparatoInterrupcion,
        aparato as u64,
        modo as u32 as u64,
        indice as u64
    )
    .manija()
}

/// Dominio DMA de un aparato.
pub fn aparato_dominio_dma(aparato: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::AparatoDominioDma, aparato as u64).manija()
}

/// Dirección física de una memoria contigua, para lo que el aparato lee por
/// fuera de la IOMMU.
pub fn aparato_direccion_fisica(aparato: Bruta, memoria: Bruta, desplazamiento: u64, largo: u64) -> Result<u64, Error> {
    sys!(Llamada::AparatoDireccionFisica, aparato as u64, memoria as u64, desplazamiento, largo).valor()
}

/// Habilita o quita el acceso del aparato al bus (bus master).
pub fn aparato_bus_maestro(aparato: Bruta, habilitar: bool) -> Result<(), Error> {
    sys!(Llamada::AparatoBusMaestro, aparato as u64, habilitar as u64).nada()
}

/// Reinicia el aparato.
pub fn aparato_reiniciar(aparato: Bruta) -> Result<(), Error> {
    sys!(Llamada::AparatoReiniciar, aparato as u64).nada()
}

/// Antes (`volvio` falso) y después de que el aparato se reinicie con sus propios
/// registros: el núcleo guarda y repone su configuración PCI.
pub fn aparato_reinicio_propio(aparato: Bruta, volvio: bool) -> Result<(), Error> {
    sys!(Llamada::AparatoReinicioPropio, aparato as u64, volvio as u64).nada()
}

/// Cantidad de vectores disponibles en un modo de interrupción.
pub fn aparato_capacidad_interrupciones(
    aparato: Bruta,
    modo: ModoInterrupcion,
) -> Result<u32, Error> {
    Ok(sys!(
        Llamada::AparatoCapacidadInterrupciones,
        aparato as u64,
        modo as u32 as u64
    )
    .valor()? as u32)
}

/// Fija páginas para DMA y las mapea en la IOMMU; escribe en `direcciones_bus`
/// una dirección por página (o una sola con `FIJAR_CONTIGUO`).
///
/// La interfaz da siete datos y la convención solo tiene seis registros, así
/// que `permisos` (`mapeo::LEER/ESCRIBIR`, bits 0..8), `opciones` (`FIJAR_*`,
/// bits 8..32) y la capacidad de `direcciones_bus` (bits 32..64) viajan juntos
/// en el quinto argumento (`r8`) y el puntero a las direcciones en el sexto (`r9`).
pub fn dominio_fijar(
    dominio: Bruta,
    memoria: Bruta,
    desplazamiento: u64,
    largo: u64,
    permisos: u32,
    opciones: u32,
    direcciones_bus: &mut [u64],
) -> Result<Bruta, Error> {
    let empaquetado = (permisos as u64 & 0xff)
        | ((opciones as u64 & 0x00ff_ffff) << 8)
        | ((direcciones_bus.len() as u64 & 0xffff_ffff) << 32);
    sys!(
        Llamada::DominioFijar,
        dominio as u64,
        memoria as u64,
        desplazamiento,
        largo,
        empaquetado,
        dir_s_mut(direcciones_bus)
    )
    .manija()
}

/// Espera el disparo de una interrupción; devuelve el instante del disparo.
pub fn interrupcion_esperar(interrupcion: Bruta, plazo: Instante) -> Result<Instante, Error> {
    Ok(sys!(
        Llamada::InterrupcionEsperar,
        interrupcion as u64,
        plazo as u64
    )
    .valor()? as Instante)
}

/// Confirma la interrupción y la vuelve a habilitar.
pub fn interrupcion_confirmar(interrupcion: Bruta) -> Result<(), Error> {
    sys!(Llamada::InterrupcionConfirmar, interrupcion as u64).nada()
}

/// Cada disparo encola un paquete en el puerto.
pub fn interrupcion_vincular(interrupcion: Bruta, puerto: Bruta, clave: u64) -> Result<(), Error> {
    sys!(
        Llamada::InterrupcionVincular,
        interrupcion as u64,
        puerto as u64,
        clave
    )
    .nada()
}

/// Afinidad del vector: bit n de la máscara = CPU n (largo en bytes).
pub fn interrupcion_afinidad(interrupcion: Bruta, mascara: &[u64]) -> Result<(), Error> {
    sys!(
        Llamada::InterrupcionAfinidad,
        interrupcion as u64,
        dir_s(mascara),
        core::mem::size_of_val(mascara) as u64
    )
    .nada()
}

/// Interrupción de la plataforma (líneas ISA, SCI, GPE…).
pub fn interrupcion_plataforma(
    recurso: Bruta,
    descripcion: &PlataformaInterrupcion,
) -> Result<Bruta, Error> {
    sys!(
        Llamada::InterrupcionPlataforma,
        recurso as u64,
        dir(descripcion)
    )
    .manija()
}

/// Habilita o quita puertos E/S para este proceso.
pub fn puertos_es(
    recurso: Bruta,
    puerto_inicio: u16,
    cantidad: u32,
    habilitar: bool,
) -> Result<(), Error> {
    sys!(
        Llamada::PuertosEs,
        recurso as u64,
        puerto_inicio as u64,
        cantidad as u64,
        habilitar as u64
    )
    .nada()
}

/// Memoria del framebuffer del firmware y su descripción.
pub fn pantalla_obtener(recurso: Bruta) -> Result<(Bruta, InfoPantalla), Error> {
    let mut info = InfoPantalla::default();
    let manija = sys!(Llamada::PantallaObtener, recurso as u64, dir_mut(&mut info)).manija()?;
    Ok((manija, info))
}

/// Dice al núcleo qué superficie se ve ahora: `memoria` (de un BAR del aparato
/// de pantalla) desde `desplazamiento`, descrita por `info`. Con `memoria` = 0
/// (e `info` sin uso) es la que dejó el firmware.
pub fn pantalla_cambiar(recurso: Bruta, memoria: Bruta, desplazamiento: u64, info: &InfoPantalla) -> Result<(), Error> {
    sys!(Llamada::PantallaCambiar, recurso as u64, memoria as u64, desplazamiento, dir(info)).nada()
}

/// Copia una tabla ACPI (por firma e índice) en el búfer. Devuelve los bytes
/// escritos; si no cabe, el error trae en `extra` el tamaño necesario.
pub fn acpi_tabla(
    recurso: Bruta,
    firma: &[u8; 4],
    indice: u32,
    destino: &mut [u8],
) -> Result<usize, ErrorBufer> {
    let r = sys!(
        Llamada::AcpiTabla,
        recurso as u64,
        dir(firma),
        indice as u64,
        dir_s_mut(destino),
        destino.len() as u64
    );
    match r.tamano() {
        Ok(n) => Ok(n),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Evalúa un objeto del espacio de nombres ACPI. `argumentos` es un `ValorAcpi`
/// serializado (tipo `u32` y dato, ver `interfaz::valor_acpi`) o `None`. El
/// resultado vuelve serializado igual; se devuelven los bytes escritos y, si
/// no caben, el error trae en `extra` el tamaño necesario.
pub fn acpi_evaluar(
    recurso: Bruta,
    ruta: &str,
    argumentos: Option<&[u8]>,
    resultado: &mut [u8],
) -> Result<usize, ErrorBufer> {
    let direccion_argumentos = match argumentos {
        Some(a) => dir_s(a),
        None => 0,
    };
    let r = sys!(
        Llamada::AcpiEvaluar,
        recurso as u64,
        ruta.as_ptr() as u64,
        ruta.len() as u64,
        direccion_argumentos,
        dir_s_mut(resultado),
        resultado.len() as u64
    );
    match r.tamano() {
        Ok(n) => Ok(n),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Una operación (`operacion_ec`) sobre un byte del controlador embebido.
/// Devuelve el que había. El recurso es `Acpi`.
pub fn acpi_ec(recurso: Bruta, operacion: u32, direccion: u8, valor: u8, mascara: u8) -> Result<u8, Error> {
    sys!(Llamada::AcpiEc, recurso as u64, u64::from(operacion), u64::from(direccion), u64::from(valor), u64::from(mascara))
        .tamano()
        .map(|v| v as u8)
}

/// Puertos seguidos sin que el AML entre en medio (`operacion_puerto`).
pub fn acpi_puertos_con_ec(recurso: Bruta, puertos: Bruta, mutex: &str, operaciones: &mut [u8]) -> Result<(), Error> {
    let cantidad = operaciones.len() / comun::aparatos_acpi::operacion_puerto::BYTES;
    sys!(
        Llamada::AcpiPuertosConEc,
        recurso as u64,
        puertos as u64,
        dir_s(mutex.as_bytes()),
        mutex.len() as u64,
        dir_s_mut(operaciones),
        cantidad as u64
    )
    .nada()
}

/// Las estructuras SMBIOS 3. Si no caben, el error trae en `extra` el tamaño.
pub fn equipo_smbios(recurso: Bruta, destino: &mut [u8]) -> Result<usize, ErrorBufer> {
    let r = sys!(Llamada::EquipoSmbios, recurso as u64, dir_s_mut(destino), destino.len() as u64);
    match r.tamano() {
        Ok(n) => Ok(n),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Deriva un recurso con solo una parte del raíz.
pub fn recurso_derivar(recurso: Bruta, tipo: TipoRecurso) -> Result<Bruta, Error> {
    sys!(Llamada::RecursoDerivar, recurso as u64, tipo as u32 as u64).manija()
}

// ---------------------------------------------------------------------------
// Energía
// ---------------------------------------------------------------------------

/// Apaga el equipo. Solo vuelve si falla, y devuelve el error.
pub fn energia_apagar(recurso: Bruta) -> Error {
    match sys!(Llamada::EnergiaApagar, recurso as u64).nada() {
        Ok(()) => Error::Interno,
        Err(e) => e,
    }
}

/// Reinicia el equipo. Solo vuelve si falla, y devuelve el error.
pub fn energia_reiniciar(recurso: Bruta) -> Error {
    match sys!(Llamada::EnergiaReiniciar, recurso as u64).nada() {
        Ok(()) => Error::Interno,
        Err(e) => e,
    }
}

/// Suspende el equipo; vuelve al reanudar.
pub fn energia_suspender(recurso: Bruta, peticion: &Suspension) -> Result<(), Error> {
    sys!(Llamada::EnergiaSuspender, recurso as u64, dir(peticion)).nada()
}

/// Fija la política de frecuencia.
pub fn energia_frecuencia(recurso: Bruta, politica: &PoliticaFrecuencia) -> Result<(), Error> {
    sys!(Llamada::EnergiaFrecuencia, recurso as u64, dir(politica)).nada()
}

/// Aparato ACPI número `indice` y cuántos hay (el índice 0 vuelve a leer la lista).
pub fn acpi_aparato_info(recurso: Bruta, indice: u32, info: &mut InfoAparatoAcpi) -> Result<u32, Error> {
    let (_, cantidad) = sys!(Llamada::AcpiAparatoInfo, recurso as u64, indice as u64, dir_mut(info)).par()?;
    u32::try_from(cantidad).map_err(|_| Error::Interno)
}

/// Toma en exclusiva el aparato ACPI de esa ruta.
pub fn acpi_aparato_abrir(recurso: Bruta, ruta: &str) -> Result<Bruta, Error> {
    sys!(Llamada::AcpiAparatoAbrir, recurso as u64, ruta.as_ptr() as u64, ruta.len() as u64).manija()
}

/// Evalúa un nombre del aparato. `argumentos` y el resultado van en el formato
/// de `interfaz::valor_acpi`. Con `BuferChico` el método ya corrió.
pub fn acpi_aparato_evaluar(
    aparato: Bruta,
    nombre: &str,
    argumentos: Option<&[u8]>,
    resultado: &mut [u8],
    plazo_ns: u64,
) -> Result<usize, ErrorBufer> {
    let pedido = PedidoEvaluar {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        argumentos: argumentos.map_or(0, dir_s),
        resultado: dir_s_mut(resultado),
        largo_resultado: resultado.len() as u64,
        plazo_ns,
    };
    let r = sys!(Llamada::AcpiAparatoEvaluar, aparato as u64, dir(&pedido));
    match r.tamano() {
        Ok(n) => Ok(n),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Bytes del `_CRS` del aparato.
pub fn acpi_aparato_plantilla(aparato: Bruta, bufer: &mut [u8]) -> Result<usize, ErrorBufer> {
    let r = sys!(
        Llamada::AcpiAparatoRecurso,
        aparato as u64,
        clase_recurso::PLANTILLA as u64,
        0,
        dir_s_mut(bufer),
        bufer.len() as u64
    );
    match r.tamano() {
        Ok(n) => Ok(n),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Toma el recurso `indice` de esa clase (`clase_recurso`, salvo `PLANTILLA`).
/// Los dos valores dependen de la clase.
pub fn acpi_aparato_recurso(aparato: Bruta, clase: u32, indice: u32) -> Result<(u64, u64), Error> {
    sys!(Llamada::AcpiAparatoRecurso, aparato as u64, clase as u64, indice as u64).par()
}

/// Una orden de `aparatos_acpi::orden` sin punteros.
pub fn acpi_aparato_operar(aparato: Bruta, orden: u32, a: u64, b: u64, c: u64) -> Result<u64, Error> {
    if matches!(orden, orden_acpi::ASIGNAR | orden_acpi::GPIO_CAMBIO | orden_acpi::EXISTE) {
        // Esas llevan direcciones: tienen su propia función.
        return Err(Error::ArgumentoInvalido);
    }
    sys!(Llamada::AcpiAparatoOperar, aparato as u64, orden as u64, a, b, c).valor()
}

/// `_SRS` con esa plantilla.
pub fn acpi_aparato_asignar(aparato: Bruta, plantilla: &[u8]) -> Result<(), Error> {
    sys!(
        Llamada::AcpiAparatoOperar,
        aparato as u64,
        orden_acpi::ASIGNAR as u64,
        dir_s(plantilla),
        plantilla.len() as u64
    )
    .nada()
}

/// Cuántos argumentos toma ese método del aparato (0 si es un objeto de datos),
/// sin evaluarlo. `None` si no lo tiene.
pub fn acpi_aparato_argumentos(aparato: Bruta, nombre: &str) -> Result<Option<usize>, Error> {
    let hay = sys!(
        Llamada::AcpiAparatoOperar,
        aparato as u64,
        orden_acpi::EXISTE as u64,
        nombre.as_ptr() as u64,
        nombre.len() as u64
    )
    .valor()?;
    Ok((hay as usize).checked_sub(1))
}

/// Saca el siguiente cambio de pines por hacer.
pub fn acpi_gpio_cambio(aparato: Bruta) -> Result<Option<CambioGpio>, Error> {
    let mut cambio = CambioGpio::default();
    let hubo =
        sys!(Llamada::AcpiAparatoOperar, aparato as u64, orden_acpi::GPIO_CAMBIO as u64, dir_mut(&mut cambio)).valor()?;
    Ok((hubo != 0).then_some(cambio))
}

/// Canal por donde llegan los accesos del AML a ese espacio.
pub fn acpi_espacio_atender(aparato: Bruta, espacio: u8) -> Result<Bruta, Error> {
    sys!(Llamada::AcpiEspacioAtender, aparato as u64, espacio as u64).manija()
}

/// El reposo activo de la máquina.
pub fn acpi_reposo_info(recurso: Bruta) -> Result<InfoReposoActivo, Error> {
    let mut info = InfoReposoActivo::default();
    sys!(Llamada::AcpiReposoInfo, recurso as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Información de energía.
pub fn energia_info(recurso: Bruta) -> Result<InfoEnergia, Error> {
    let mut info = InfoEnergia::default();
    sys!(Llamada::EnergiaInfo, recurso as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Energía, límites, temperatura y frecuencia del paquete de la CPU `cpu`.
pub fn energia_medir(recurso: Bruta, cpu: u32) -> Result<interfaz::MedicionEnergia, Error> {
    let mut m = interfaz::MedicionEnergia::default();
    sys!(
        Llamada::EnergiaMediciones,
        recurso as u64,
        interfaz::operacion_energia::LEER,
        u64::from(cpu),
        dir_mut(&mut m)
    )
    .nada()?;
    Ok(m)
}

/// Fija un límite de potencia del paquete de la CPU `cpu`.
pub fn energia_limitar(recurso: Bruta, cpu: u32, limite: &interfaz::LimitePotencia) -> Result<(), Error> {
    sys!(
        Llamada::EnergiaMediciones,
        recurso as u64,
        interfaz::operacion_energia::LIMITAR,
        u64::from(cpu),
        dir(limite)
    )
    .nada()
}

/// Tiempo que el procesador contó en cada estado de reposo de la CPU `cpu`.
pub fn energia_residencias(recurso: Bruta, cpu: u32) -> Result<interfaz::ResidenciasEnergia, Error> {
    let mut r = interfaz::ResidenciasEnergia::default();
    sys!(
        Llamada::EnergiaMediciones,
        recurso as u64,
        interfaz::operacion_energia::RESIDENCIAS,
        u64::from(cpu),
        dir_mut(&mut r)
    )
    .nada()?;
    Ok(r)
}

/// De qué nodos sale la memoria de un hilo (0: el actual) o de un objeto de
/// memoria. `modo` es de `politica_nodos`.
pub fn memoria_politica(manija: Bruta, modo: u64, nodos: u64) -> Result<(), Error> {
    sys!(Llamada::MemoriaPolitica, manija as u64, modo, nodos).nada()
}

/// `EnergiaAspm`: aplica `politica` (`politica_aspm::*`; `CONSULTAR` solo
/// lee) y escribe el estado de cada enlace en `destino`. Devuelve cuántos
/// enlaces hay (pueden ser más que `destino.len()`). `Hardware` si algún
/// enlace quedó distinto de lo pedido (los datos igual se escriben).
pub fn energia_aspm(recurso: Bruta, politica: u32, destino: &mut [interfaz::EnlaceAspm]) -> Result<usize, Error> {
    sys!(
        Llamada::EnergiaAspm,
        recurso as u64,
        politica as u64,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .tamano()
}

/// `HibernacionPreparar`: congela, toma la instantánea y la deja lista para
/// leer. Vuelve con `estado_hibernacion::TOMADA`, o con `RESTAURADA` en el
/// sistema restaurado desde la imagen.
pub fn hibernacion_preparar(recurso: Bruta, peticion: &interfaz::PeticionHibernacion) -> Result<interfaz::InfoHibernacion, Error> {
    let mut info = interfaz::InfoHibernacion::default();
    sys!(Llamada::HibernacionPreparar, recurso as u64, dir(peticion), dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// `HibernacionLeer`: copia la imagen desde `desplazamiento`; 0 al final.
pub fn hibernacion_leer(recurso: Bruta, desplazamiento: u64, destino: &mut [u8]) -> Result<usize, Error> {
    sys!(
        Llamada::HibernacionLeer,
        recurso as u64,
        desplazamiento,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .tamano()
}

/// `HibernacionTerminar`: `modo_hibernacion::CANCELAR`, `ENTRAR` o `APAGAR`
/// (estos dos no vuelven si funcionan).
pub fn hibernacion_terminar(recurso: Bruta, modo: u32) -> Result<(), Error> {
    sys!(Llamada::HibernacionTerminar, recurso as u64, modo as u64).nada()
}

/// Evento con `senales::ENERGIA`; los eventos se leen con `energia_eventos`.
pub fn energia_eventos_obtener(recurso: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::EnergiaEventosObtener, recurso as u64).manija()
}

/// Máscara de `evento_energia` pendientes (y los limpia).
pub fn energia_eventos(recurso: Bruta) -> Result<u32, Error> {
    Ok(sys!(Llamada::EnergiaEventos, recurso as u64).valor()? as u32)
}

// ---------------------------------------------------------------------------
// Mediciones, contadores y depuración
// ---------------------------------------------------------------------------

/// Mediciones de una CPU.
pub fn mediciones_cpu(recurso: Bruta, cpu: u32) -> Result<MedicionesCpu, Error> {
    let mut m = MedicionesCpu::default();
    sys!(
        Llamada::MedicionesCpu,
        recurso as u64,
        cpu as u64,
        dir_mut(&mut m)
    )
    .nada()?;
    Ok(m)
}

/// Mediciones del sistema.
pub fn mediciones_sistema(recurso: Bruta) -> Result<MedicionesSistema, Error> {
    let mut m = MedicionesSistema::default();
    sys!(Llamada::MedicionesSistema, recurso as u64, dir_mut(&mut m)).nada()?;
    Ok(m)
}

/// Contadores de rendimiento (PMU) de un hilo o CPU.
pub fn contadores_crear(recurso: Bruta, configuracion: &ConfigContadores) -> Result<Bruta, Error> {
    sys!(Llamada::ContadoresCrear, recurso as u64, dir(configuracion)).manija()
}

/// Lee los valores de los contadores.
pub fn contadores_leer(contadores: Bruta, valores: &mut [u64]) -> Result<(), Error> {
    sys!(
        Llamada::ContadoresLeer,
        contadores as u64,
        dir_s_mut(valores),
        valores.len() as u64
    )
    .nada()
}

/// Habilita o detiene los contadores.
pub fn contadores_controlar(contadores: Bruta, habilitar: bool) -> Result<(), Error> {
    sys!(
        Llamada::ContadoresControlar,
        contadores as u64,
        habilitar as u64
    )
    .nada()
}

/// Pone, dispara y quita puntos de parada del núcleo en la CPU actual, sin
/// detener la máquina.
pub fn depurador_probar(recurso: Bruta) -> Result<PruebaDepurador, Error> {
    let mut prueba = PruebaDepurador::default();
    sys!(Llamada::DepuradorProbar, recurso as u64, dir_mut(&mut prueba)).nada()?;
    Ok(prueba)
}

/// Conecta este programa como transporte del depurador del núcleo
/// (`modo_depurador::MONITOR` o `GDB`). Pide un recurso `Depuracion`.
pub fn depuracion_conectar(recurso: Bruta, modo: u32) -> Result<Bruta, Error> {
    sys!(Llamada::DepuracionConectar, recurso as u64, u64::from(modo), 0u64, 0u64).manija()
}

/// Conecta este programa como transporte del depurador que sale por la red
/// (`modo` con `modo_depurador::RED`). Solo funciona si el usuario arrancó
/// con la opción `depuracion_red=<clave>` (si no, `NoEncontrado`); escribe la
/// clave en `clave` y devuelve (transporte, largo de la clave).
pub fn depuracion_conectar_red(
    recurso: Bruta,
    modo: u32,
    clave: &mut [u8; interfaz::MAX_CLAVE_DEPURACION_RED],
) -> Result<(Bruta, usize), Error> {
    let (manija, largo) = sys!(
        Llamada::DepuracionConectar,
        recurso as u64,
        u64::from(modo | interfaz::modo_depurador::RED),
        dir_s_mut(&mut clave[..]),
        clave.len() as u64
    )
    .par()?;
    Ok((manija as Bruta, (largo as usize).min(interfaz::MAX_CLAVE_DEPURACION_RED)))
}

/// Entrega `entrada` al depurador del núcleo y saca en `salida` lo que tenga
/// para el otro lado, esperando hasta `espera_ns` si no hay nada. Devuelve
/// (bytes escritos en `salida`, bytes de `entrada` que tomó).
pub fn depuracion_intercambiar(
    transporte: Bruta,
    entrada: &[u8],
    salida: &mut [u8],
    espera_ns: u64,
) -> Result<(usize, usize), Error> {
    let (escritos, tomados) = sys!(
        Llamada::DepuracionIntercambiar,
        transporte as u64,
        dir_s(entrada),
        entrada.len() as u64,
        dir_s_mut(salida),
        salida.len() as u64,
        espera_ns
    )
    .par()?;
    Ok((escritos as usize, tomados as usize))
}

/// Activa puntos de traza del núcleo.
pub fn traza_controlar(recurso: Bruta, categorias: u64) -> Result<(), Error> {
    sys!(Llamada::TrazaControlar, recurso as u64, categorias).nada()
}

/// Lee eventos de traza de una CPU; devuelve los bytes escritos.
pub fn traza_leer(recurso: Bruta, cpu: u32, destino: &mut [u8]) -> Result<usize, Error> {
    sys!(
        Llamada::TrazaLeer,
        recurso as u64,
        cpu as u64,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .tamano()
}

// ---------------------------------------------------------------------------
// Virtualización
// ---------------------------------------------------------------------------

/// Crea una máquina virtual.
pub fn maquina_crear(recurso: Bruta) -> Result<Bruta, Error> {
    sys!(Llamada::MaquinaCrear, recurso as u64).manija()
}

/// Mapea memoria en el espacio del invitado.
pub fn maquina_mapear(
    maquina: Bruta,
    memoria: Bruta,
    desplazamiento: u64,
    direccion_invitado: u64,
    largo: u64,
    permisos: u32,
) -> Result<(), Error> {
    sys!(
        Llamada::MaquinaMapear,
        maquina as u64,
        memoria as u64,
        desplazamiento,
        direccion_invitado,
        largo,
        permisos as u64
    )
    .nada()
}

/// Quita un rango del espacio del invitado.
pub fn maquina_desmapear(maquina: Bruta, direccion_invitado: u64, largo: u64) -> Result<(), Error> {
    sys!(
        Llamada::MaquinaDesmapear,
        maquina as u64,
        direccion_invitado,
        largo
    )
    .nada()
}

/// Atrapa accesos del invitado a un rango y los entrega como paquetes del puerto.
pub fn maquina_trampa(
    maquina: Bruta,
    tipo_trampa: u32,
    direccion: u64,
    largo: u64,
    puerto: Bruta,
    clave: u64,
) -> Result<(), Error> {
    sys!(
        Llamada::MaquinaTrampa,
        maquina as u64,
        tipo_trampa as u64,
        direccion,
        largo,
        puerto as u64,
        clave
    )
    .nada()
}

/// Crea un procesador virtual ligado al hilo que lo crea.
pub fn procesador_virtual_crear(maquina: Bruta, entrada: u64) -> Result<Bruta, Error> {
    sys!(Llamada::ProcesadorVirtualCrear, maquina as u64, entrada).manija()
}

/// Corre el invitado hasta su próxima salida.
pub fn procesador_virtual_correr(procesador: Bruta) -> Result<SalidaInvitado, Error> {
    let mut salida = SalidaInvitado::default();
    sys!(
        Llamada::ProcesadorVirtualCorrer,
        procesador as u64,
        dir_mut(&mut salida)
    )
    .nada()?;
    Ok(salida)
}

/// Lee un tipo de estado del procesador virtual.
pub fn procesador_virtual_leer_estado(
    procesador: Bruta,
    tipo_estado: u32,
    destino: &mut [u8],
) -> Result<(), Error> {
    sys!(
        Llamada::ProcesadorVirtualLeerEstado,
        procesador as u64,
        tipo_estado as u64,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .nada()
}

/// Escribe un tipo de estado del procesador virtual.
pub fn procesador_virtual_escribir_estado(
    procesador: Bruta,
    tipo_estado: u32,
    origen: &[u8],
) -> Result<(), Error> {
    sys!(
        Llamada::ProcesadorVirtualEscribirEstado,
        procesador as u64,
        tipo_estado as u64,
        dir_s(origen),
        origen.len() as u64
    )
    .nada()
}

/// Inyecta una interrupción en el invitado.
pub fn procesador_virtual_interrumpir(procesador: Bruta, vector: u32) -> Result<(), Error> {
    sys!(
        Llamada::ProcesadorVirtualInterrumpir,
        procesador as u64,
        vector as u64
    )
    .nada()
}

// ---------------------------------------------------------------------------
// Variables de UEFI (NVRAM)

/// El `NombreVariableEfi` que espera el núcleo para `nombre` (unidades UTF-16
/// sin el 0 final) y `guid`.
fn nombre_variable(nombre: &[u16], guid: &GuidEfi) -> NombreVariableEfi {
    NombreVariableEfi {
        nombre: nombre.as_ptr() as u64,
        largo_nombre: nombre.len() as u64,
        guid: *guid,
    }
}

/// Lee una variable de UEFI en el búfer. Devuelve los bytes escritos y sus
/// atributos (`variable_efi::*`); si no cabe, el error trae en `extra` el
/// tamaño necesario.
pub fn efi_variable_leer(
    recurso: Bruta,
    nombre: &[u16],
    guid: &GuidEfi,
    destino: &mut [u8],
) -> Result<(usize, u32), ErrorBufer> {
    let pedido = nombre_variable(nombre, guid);
    let r = sys!(
        Llamada::EfiVariableLeer,
        recurso as u64,
        dir(&pedido),
        dir_s_mut(destino),
        destino.len() as u64
    );
    match r.par() {
        Ok((n, atributos)) => Ok((n as usize, atributos as u32)),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Crea, reemplaza o (con `variable_efi::AGREGAR`) agrega datos a una
/// variable de UEFI. Sin datos y sin `AGREGAR`, el firmware la borra.
pub fn efi_variable_escribir(
    recurso: Bruta,
    nombre: &[u16],
    guid: &GuidEfi,
    atributos: u32,
    datos: &[u8],
) -> Result<(), Error> {
    let pedido = nombre_variable(nombre, guid);
    sys!(
        Llamada::EfiVariableEscribir,
        recurso as u64,
        dir(&pedido),
        atributos as u64,
        dir_s(datos),
        datos.len() as u64
    )
    .nada()
}

/// La variable de UEFI que sigue a `anterior` (`None` = la primera): escribe
/// su nombre en `destino` (unidades UTF-16 sin el 0 final) y devuelve cuántas
/// unidades y su GUID. `NoEncontrado` al terminar; si no cabe, el error trae
/// en `extra` las unidades necesarias.
pub fn efi_variable_siguiente(
    recurso: Bruta,
    anterior: Option<(&[u16], &GuidEfi)>,
    destino: &mut [u16],
) -> Result<(usize, GuidEfi), ErrorBufer> {
    let pedido = match anterior {
        Some((nombre, guid)) => nombre_variable(nombre, guid),
        None => NombreVariableEfi::default(),
    };
    let mut guid = GuidEfi::default();
    let r = sys!(
        Llamada::EfiVariableSiguiente,
        recurso as u64,
        dir(&pedido),
        dir_s_mut(destino),
        destino.len() as u64,
        dir_mut(&mut guid)
    );
    match r.tamano() {
        Ok(n) => Ok((n, guid)),
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Borra una variable de UEFI.
pub fn efi_variable_borrar(recurso: Bruta, nombre: &[u16], guid: &GuidEfi) -> Result<(), Error> {
    let pedido = nombre_variable(nombre, guid);
    sys!(Llamada::EfiVariableBorrar, recurso as u64, dir(&pedido)).nada()
}

/// Espacio del almacén de variables de UEFI para variables con `atributos`.
pub fn efi_variables_info(recurso: Bruta, atributos: u32) -> Result<InfoVariablesEfi, Error> {
    let mut info = InfoVariablesEfi::default();
    sys!(
        Llamada::EfiVariablesInfo,
        recurso as u64,
        atributos as u64,
        dir_mut(&mut info)
    )
    .nada()?;
    Ok(info)
}

// ---------------------------------------------------------------------------
// Carga de programas y paso de manijas
// ---------------------------------------------------------------------------

/// Carga en el espacio de `proceso` el ELF static-pie que ocupa
/// `[desplazamiento, desplazamiento + largo)` de `memoria` (base aleatoria,
/// reubicaciones, pila, página de tiempo y símbolos; la memoria la paga el
/// grupo de `proceso`). No crea ni arranca hilos.
pub fn proceso_cargar(
    proceso: Bruta,
    memoria: Bruta,
    desplazamiento: u64,
    largo: u64,
) -> Result<ProgramaCargado, Error> {
    let mut cargado = ProgramaCargado::default();
    sys!(
        Llamada::ProcesoCargar,
        proceso as u64,
        memoria as u64,
        desplazamiento,
        largo,
        dir_mut(&mut cargado)
    )
    .nada()?;
    Ok(cargado)
}

/// Mueve `manija` a la tabla de `proceso` con `derechos` (o
/// `derechos::MISMOS`) y devuelve cómo se llama allí. Si falla, la manija
/// sigue siendo de este proceso con el mismo valor.
pub fn proceso_dar_manija(proceso: Bruta, manija: Bruta, derechos: u32) -> Result<Bruta, Error> {
    sys!(
        Llamada::ProcesoDarManija,
        proceso as u64,
        manija as u64,
        derechos as u64
    )
    .manija()
}

// ---------------------------------------------------------------------------
// Estadísticas del núcleo
// ---------------------------------------------------------------------------

/// Lista los hijos del nodo `ruta` del árbol de estadísticas: escribe en
/// `destino` una entrada por hijo (`comun::estadisticas`) y devuelve los bytes
/// escritos y la cantidad de hijos. Con `BuferChico`, `extra` trae los bytes
/// necesarios. `DebeEsperar`: el núcleo no pudo leerlo sin esperar a un
/// candado; se vuelve a pedir.
pub fn estadisticas_listar(
    recurso: Bruta,
    ruta: &str,
    destino: &mut [u8],
) -> Result<(usize, usize), ErrorBufer> {
    let r = sys!(
        Llamada::EstadisticasListar,
        recurso as u64,
        dir_s(ruta.as_bytes()),
        ruta.len() as u64,
        dir_s_mut(destino),
        destino.len() as u64
    );
    match r.par() {
        Ok((bytes, hijos)) => match (usize::try_from(bytes), usize::try_from(hijos)) {
            (Ok(bytes), Ok(hijos)) => Ok((bytes, hijos)),
            _ => Err(ErrorBufer::from(Error::Interno)),
        },
        Err(e) => Err(ErrorBufer::desde(e, r.rdx)),
    }
}

/// Lee el valor del nodo `ruta`, calculado ahora, y lo escribe en `destino`
/// (valor tipado de `comun::estadisticas`). Devuelve los bytes escritos. Con
/// `BuferChico`, `extra` trae los bytes necesarios; con `DebeEsperar`, se
/// vuelve a pedir.
pub fn estadisticas_leer(recurso: Bruta, ruta: &str, destino: &mut [u8]) -> Result<usize, ErrorBufer> {
    let r = sys!(
        Llamada::EstadisticasLeer,
        recurso as u64,
        dir_s(ruta.as_bytes()),
        ruta.len() as u64,
        dir_s_mut(destino),
        destino.len() as u64
    );
    r.tamano().map_err(|e| ErrorBufer::desde(e, r.rdx))
}

// ---------------------------------------------------------------------------
// Avisos de aparatos
// ---------------------------------------------------------------------------

/// Suscribe un puerto a los avisos de aparatos. Devuelve la generación actual.
pub fn aparato_eventos(recurso: Bruta, puerto: Bruta, clave: u64) -> Result<u64, Error> {
    sys!(
        Llamada::AparatoEventos,
        recurso as u64,
        puerto as u64,
        clave
    )
    .valor()
}

// ---------------------------------------------------------------------------
// Errores de hardware
// ---------------------------------------------------------------------------

/// Contadores de errores de memoria, machine check y PCIe (recurso `ErroresHardware`).
pub fn errores_contadores(recurso: Bruta) -> Result<ContadoresErrores, Error> {
    let mut c = ContadoresErrores::default();
    sys!(Llamada::ErroresContadores, recurso as u64, dir_mut(&mut c)).nada()?;
    Ok(c)
}

/// Suscribe un puerto a los avisos `ERROR_MEMORIA`. Devuelve la generación actual.
pub fn errores_suscribir(recurso: Bruta, puerto: Bruta, clave: u64) -> Result<u64, Error> {
    sys!(Llamada::ErroresSuscribir, recurso as u64, puerto as u64, clave).valor()
}

/// Estado de los errores de PCIe (AER) de la función con esa dirección.
pub fn errores_aer(recurso: Bruta, direccion: u32) -> Result<EstadoAer, Error> {
    let mut e = EstadoAer::default();
    sys!(Llamada::ErroresAer, recurso as u64, direccion as u64, dir_mut(&mut e)).nada()?;
    Ok(e)
}

/// El dueño de un aparato suscribe un puerto a los errores de PCIe del aparato.
pub fn aparato_errores(aparato: Bruta, puerto: Bruta, clave: u64) -> Result<u64, Error> {
    sys!(Llamada::AparatoErrores, aparato as u64, puerto as u64, clave).valor()
}

// ---------------------------------------------------------------------------
// Seguridad
// ---------------------------------------------------------------------------

/// Copia eventos del registro de seguridad del núcleo desde la secuencia
/// `desde`. Devuelve (eventos copiados, secuencia desde la que seguir).
pub fn seguridad_leer(recurso: Bruta, desde: u64, destino: &mut [EventoSeguridad]) -> Result<(usize, u64), Error> {
    let (n, siguiente) = sys!(
        Llamada::SeguridadLeer,
        recurso as u64,
        desde,
        dir_s_mut(destino),
        destino.len() as u64
    )
    .par()?;
    Ok((usize::try_from(n).map_err(|_| Error::Interno)?, siguiente))
}

/// Suscribe un puerto a los eventos de seguridad (`paquete::SEGURIDAD`).
/// Devuelve la secuencia del próximo evento.
pub fn seguridad_suscribir(recurso: Bruta, puerto: Bruta, clave: u64) -> Result<u64, Error> {
    sys!(Llamada::SeguridadSuscribir, recurso as u64, puerto as u64, clave).valor()
}

/// Estado de las protecciones del núcleo.
pub fn seguridad_info(recurso: Bruta) -> Result<InfoSeguridad, Error> {
    let mut info = InfoSeguridad::default();
    sys!(Llamada::SeguridadInfo, recurso as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Corre una prueba de protección del núcleo (`prueba_seguridad::*`).
pub fn seguridad_probar(recurso: Bruta, prueba: u32, argumento: u64) -> Result<u64, Error> {
    sys!(Llamada::SeguridadProbar, recurso as u64, u64::from(prueba), argumento).valor()
}

/// Pila sombra de usuario de un hilo.
pub fn hilo_pila_sombra(hilo: Bruta) -> Result<InfoPilaSombra, Error> {
    let mut info = InfoPilaSombra::default();
    sys!(Llamada::HiloPilaSombra, hilo as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

// ---------------------------------------------------------------------------
// Ancla: las protecciones de la base
// ---------------------------------------------------------------------------

/// Protecciones de la base (`proteccion_base::*`) que un proceso (0 = este)
/// tiene levantadas, y las que este núcleo sabe levantar.
pub fn ancla_info(recurso: Bruta, proceso: Bruta) -> Result<(u32, u32), Error> {
    let (levantadas, conocidas) = sys!(Llamada::AnclaInfo, recurso as u64, proceso as u64).par()?;
    let corta = |v: u64| u32::try_from(v).map_err(|_| Error::Interno);
    Ok((corta(levantadas)?, corta(conocidas)?))
}

/// Reemplaza las protecciones de la base que un proceso (0 = este) tiene
/// levantadas. Devuelve las que tenía.
pub fn ancla_levantar(recurso: Bruta, proceso: Bruta, mascara: u32) -> Result<u32, Error> {
    let anterior = sys!(Llamada::AnclaLevantar, recurso as u64, proceso as u64, u64::from(mascara)).valor()?;
    u32::try_from(anterior).map_err(|_| Error::Interno)
}

/// Lee un MSR en la CPU `cpu`. `Hardware` si no existe.
pub fn msr_leer(recurso: Bruta, cpu: u32, registro: u32) -> Result<u64, Error> {
    let (_, valor) = sys!(Llamada::MsrLeer, recurso as u64, u64::from(cpu), u64::from(registro)).par()?;
    Ok(valor)
}

/// Escribe un MSR en la CPU `cpu`. `Hardware` si no existe o no admite el
/// valor. Un valor aceptado pero equivocado puede detener la máquina.
pub fn msr_escribir(recurso: Bruta, cpu: u32, registro: u32, valor: u64) -> Result<(), Error> {
    sys!(Llamada::MsrEscribir, recurso as u64, u64::from(cpu), u64::from(registro), valor).nada()
}

// ---------------------------------------------------------------------------
// Respaldo de la memoria anónima
// ---------------------------------------------------------------------------

/// Crea un respaldo de `ranuras` páginas cuyos pedidos se avisan en `puerto`.
pub fn respaldo_crear(recurso: Bruta, puerto: Bruta, clave: u64, ranuras: u64, prioridad: u32) -> Result<Bruta, Error> {
    sys!(Llamada::RespaldoCrear, recurso as u64, puerto as u64, clave, ranuras, u64::from(prioridad)).manija()
}

/// Toma pedidos; el contenido del guardado `i` queda en `bufer[i * 4096..]`.
/// Devuelve cuántos.
pub fn respaldo_tomar(respaldo: Bruta, pedidos: &mut [PedidoRespaldo], bufer: &mut [u8]) -> Result<usize, Error> {
    sys!(
        Llamada::RespaldoTomar,
        respaldo as u64,
        dir_s_mut(pedidos),
        pedidos.len() as u64,
        dir_s_mut(bufer),
        bufer.len() as u64
    )
    .tamano()
}

/// Termina pedidos tomados; la página de la carga `i` va en `bufer[i * 4096..]`.
pub fn respaldo_completar(respaldo: Bruta, resultados: &[ResultadoRespaldo], bufer: &[u8]) -> Result<(), Error> {
    sys!(
        Llamada::RespaldoCompletar,
        respaldo as u64,
        dir_s(resultados),
        resultados.len() as u64,
        dir_s(bufer),
        bufer.len() as u64
    )
    .nada()
}

/// Cuentas de un respaldo.
pub fn respaldo_info(respaldo: Bruta) -> Result<InfoRespaldo, Error> {
    let mut info = InfoRespaldo::default();
    sys!(Llamada::RespaldoInfo, respaldo as u64, dir_mut(&mut info)).nada()?;
    Ok(info)
}

/// Retira un respaldo: el núcleo pide de vuelta todo lo que tiene.
pub fn respaldo_retirar(respaldo: Bruta) -> Result<(), Error> {
    sys!(Llamada::RespaldoRetirar, respaldo as u64).nada()
}

/// Fija la política con que el núcleo saca memoria anónima.
pub fn respaldo_politica(recurso: Bruta, politica: &PoliticaRespaldo) -> Result<(), Error> {
    sys!(Llamada::RespaldoPolitica, recurso as u64, dir(politica)).nada()
}

/// Saca hasta `paginas` páginas frías de `objetivo` (proceso, grupo o 0:
/// todos). Devuelve cuántas se empezaron a guardar.
pub fn respaldo_expulsar(recurso: Bruta, objetivo: Bruta, paginas: u64) -> Result<u64, Error> {
    sys!(Llamada::RespaldoExpulsar, recurso as u64, objetivo as u64, paginas).valor()
}

/// Excluye a un proceso del respaldo, o lo vuelve a incluir.
pub fn respaldo_excluir(recurso: Bruta, proceso: Bruta, excluir: bool) -> Result<(), Error> {
    sys!(Llamada::RespaldoExcluir, recurso as u64, proceso as u64, u64::from(excluir)).nada()
}
