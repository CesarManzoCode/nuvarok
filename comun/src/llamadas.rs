//! Interfaz estable entre los programas y el núcleo de Nuvarok.
//!
//! Es lo único del núcleo que ven los programas. Todo número y toda estructura
//! que cruza la frontera está fijado aquí; el núcleo y la biblioteca de usuario
//! usan este mismo archivo, de modo que no pueden diferir.
//!
//! # Convención de llamada
//! - Instrucción `syscall`.
//! - `rax` = número de llamada (`Llamada`).
//! - Argumentos en `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9`.
//! - Resultado en `rax`: un valor `>= 0` es éxito; un valor negativo es
//!   `-(Error as i64)`. Un segundo valor, cuando lo hay, vuelve en `rdx`.
//!   Por eso un valor de éxito en `rax` nunca usa el bit 63: un valor que
//!   puede ocupar los 64 bits (las máscaras de avisos) vuelve en `rdx`, con
//!   `rax = 0`.
//! - `rcx` y `r11` se destruyen (los usa la instrucción); el resto de los
//!   registros generales, las banderas aritméticas y el estado vectorial se
//!   conservan.
//!
//! # Arranque de hilos y programas
//! `ProcesoIniciar` y `HiloIniciar` arrancan el hilo en `entrada` con
//! `rdi = arg0`, `rsi = arg1`, el resto de los registros generales en 0, el
//! estado vectorial limpio y `rsp = (pila & !15) - 8`, con un 0 en `[rsp]`
//! como dirección de retorno: la entrada puede ser una función normal
//! `extern "C" fn(u64, u64) -> !`. Todos los programas son ELF
//! independientes de posición (static-pie); el cargador del núcleo los pone en
//! una base aleatoria y aplica sus reubicaciones `R_X86_64_RELATIVE`.
//!
//! El primer programa (`inicio`) recibe en `rdi` la manija de un canal con el
//! `MensajeInicial` y en `rsi` la base donde quedó cargado.
//!
//! Un programa arranca otro igual, con un solo mecanismo: crea el proceso
//! (`ProcesoCrear`) en el grupo que lo va a pagar, `ProcesoCargar` pone un
//! static-pie en su espacio (la memoria la paga el grupo del hijo),
//! `HiloCrear` le crea el hilo principal, `ProcesoDarManija` le entrega el
//! extremo de un canal con su `MensajeInicial` y `ProcesoIniciar` lo arranca
//! con ese canal en `rdi` y la base en `rsi`. Un programa enlazado dinámicamente (con `PT_INTERP` y
//! `DT_NEEDED`) no lo carga el núcleo: se carga su intérprete, el cargador
//! dinámico de modo usuario, que recibe el programa y sus bibliotecas como
//! memorias en el mensaje inicial (`papel::EJECUTABLE`, `papel::BIBLIOTECA`)
//! y arranca el programa con `rdx` = `EntornoDinamico`.
//!
//! # Tiempo
//! Todos los plazos son instantes absolutos del reloj monotónico, en
//! nanosegundos desde el arranque (`Instante`). `PLAZO_INFINITO` nunca vence.
//!
//! # Manijas
//! Cada objeto del núcleo se nombra, dentro de un proceso, con una manija
//! (`u32`, nunca 0) que lleva derechos. Las manijas se pueden duplicar con
//! menos derechos y transferir por canales.

/// Versión de esta interfaz. Un cambio incompatible la incrementa.
pub const VERSION_INTERFAZ: u32 = 1;

/// Instante del reloj monotónico en nanosegundos.
pub type Instante = i64;
/// Plazo que nunca vence.
pub const PLAZO_INFINITO: Instante = i64::MAX;

/// Manija de un objeto del núcleo dentro de un proceso. 0 no es válida.
pub type Manija = u32;
pub const MANIJA_INVALIDA: Manija = 0;

/// Errores que devuelve el núcleo (en `rax` como valor negativo).
#[repr(i64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Error interno del núcleo: siempre va acompañado de un registro completo.
    Interno = 1,
    /// La llamada no existe o no se puede usar en este contexto.
    NoSoportado = 2,
    /// Algún argumento no es válido.
    ArgumentoInvalido = 3,
    /// La manija no existe en este proceso.
    ManijaInvalida = 4,
    /// La manija es de otro tipo de objeto.
    TipoIncorrecto = 5,
    /// La manija no tiene los derechos que pide la operación.
    SinDerechos = 6,
    /// No hay memoria.
    SinMemoria = 7,
    /// Se alcanzó un límite del grupo o del núcleo (manijas, hilos, vectores…).
    SinRecursos = 8,
    /// Una dirección de usuario no es válida o no se pudo leer o escribir.
    DireccionInvalida = 9,
    /// Fuera del rango permitido.
    FueraDeRango = 10,
    /// El objeto está en un estado que no permite la operación.
    EstadoIncorrecto = 11,
    /// La operación tendría que esperar y se pidió no esperar.
    DebeEsperar = 12,
    /// Venció el plazo.
    PlazoVencido = 13,
    /// La espera fue interrumpida por un aviso.
    Interrumpido = 14,
    /// El otro extremo del canal ya está cerrado.
    ParCerrado = 15,
    /// Ya existe.
    YaExiste = 16,
    /// No se encontró lo pedido.
    NoEncontrado = 17,
    /// El búfer es demasiado chico; el tamaño necesario vuelve en `rdx`.
    BuferChico = 18,
    /// El recurso está ocupado por otro.
    Ocupado = 19,
    /// La operación fue cancelada.
    Cancelado = 20,
    /// El valor de la dirección no era el esperado (futex).
    ValorDistinto = 21,
    /// Error del hardware (el registro del núcleo tiene el detalle).
    Hardware = 22,
    /// Los datos de un archivo o tabla no tienen el formato esperado.
    FormatoInvalido = 23,
}

impl Error {
    pub const fn desde_codigo(codigo: i64) -> Option<Error> {
        Some(match -codigo {
            1 => Error::Interno,
            2 => Error::NoSoportado,
            3 => Error::ArgumentoInvalido,
            4 => Error::ManijaInvalida,
            5 => Error::TipoIncorrecto,
            6 => Error::SinDerechos,
            7 => Error::SinMemoria,
            8 => Error::SinRecursos,
            9 => Error::DireccionInvalida,
            10 => Error::FueraDeRango,
            11 => Error::EstadoIncorrecto,
            12 => Error::DebeEsperar,
            13 => Error::PlazoVencido,
            14 => Error::Interrumpido,
            15 => Error::ParCerrado,
            16 => Error::YaExiste,
            17 => Error::NoEncontrado,
            18 => Error::BuferChico,
            19 => Error::Ocupado,
            20 => Error::Cancelado,
            21 => Error::ValorDistinto,
            22 => Error::Hardware,
            23 => Error::FormatoInvalido,
            _ => return None,
        })
    }

    pub const fn nombre(self) -> &'static str {
        match self {
            Error::Interno => "error interno",
            Error::NoSoportado => "no soportado",
            Error::ArgumentoInvalido => "argumento inválido",
            Error::ManijaInvalida => "manija inválida",
            Error::TipoIncorrecto => "tipo de objeto incorrecto",
            Error::SinDerechos => "sin derechos",
            Error::SinMemoria => "sin memoria",
            Error::SinRecursos => "sin recursos",
            Error::DireccionInvalida => "dirección inválida",
            Error::FueraDeRango => "fuera de rango",
            Error::EstadoIncorrecto => "estado incorrecto",
            Error::DebeEsperar => "debe esperar",
            Error::PlazoVencido => "plazo vencido",
            Error::Interrumpido => "interrumpido",
            Error::ParCerrado => "el otro extremo está cerrado",
            Error::YaExiste => "ya existe",
            Error::NoEncontrado => "no encontrado",
            Error::BuferChico => "búfer chico",
            Error::Ocupado => "ocupado",
            Error::Cancelado => "cancelado",
            Error::ValorDistinto => "valor distinto",
            Error::Hardware => "error de hardware",
            Error::FormatoInvalido => "formato inválido",
        }
    }
}

/// Tipos de objeto del núcleo.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoObjeto {
    Proceso = 1,
    Hilo = 2,
    /// Espacio de direcciones de un proceso.
    Espacio = 3,
    /// Objeto de memoria (páginas anónimas, físicas o provistas por un paginador).
    Memoria = 4,
    Canal = 5,
    Puerto = 6,
    Evento = 7,
    /// Par de eventos: señalar uno se ve en el otro.
    ParEventos = 8,
    Temporizador = 9,
    /// Interrupción de un aparato o de la plataforma, entregada a modo usuario.
    Interrupcion = 10,
    /// Aparato PCI entregado a un manejador de modo usuario.
    Aparato = 11,
    /// Dominio de acceso directo a memoria de un aparato (traducido por la IOMMU).
    DominioDma = 12,
    /// Páginas fijadas para acceso directo a memoria.
    Fijacion = 13,
    /// Grupo de procesos con contabilidad y límites.
    Grupo = 14,
    /// Paginador: provee el contenido de objetos de memoria.
    Paginador = 15,
    /// Recurso privilegiado (raíz o una parte: puertos E/S, energía, aparatos…).
    Recurso = 16,
    /// Excepción pendiente de un hilo, entregada por un canal de excepciones.
    Excepcion = 17,
    /// Hilo suspendido: mientras exista la manija, el hilo no corre.
    Suspension = 18,
    /// Máquina virtual (virtualización con AMD-V o Intel VT-x).
    MaquinaVirtual = 19,
    /// Procesador virtual de una máquina virtual.
    ProcesadorVirtual = 20,
    /// Contadores de rendimiento del procesador asignados a un hilo o CPU.
    Contadores = 21,
    /// Respaldo de la memoria anónima (`RespaldoCrear`).
    Respaldo = 24,
    /// Transporte del depurador del núcleo entregado a modo usuario
    /// (`DepuracionConectar`): por él pasan los bytes del protocolo remoto de
    /// gdb o del monitor. Se ve `LEGIBLE` cuando el núcleo tiene bytes para
    /// entregar.
    TransporteDepuracion = 23,
    /// Aparato que solo describe ACPI, entregado en exclusiva
    /// (`AcpiAparatoAbrir`, ver `aparatos_acpi`).
    AparatoAcpi = 25,
}

/// Derechos de una manija (bits).
pub mod derechos {
    pub const DUPLICAR: u32 = 1 << 0;
    pub const TRANSFERIR: u32 = 1 << 1;
    pub const LEER: u32 = 1 << 2;
    pub const ESCRIBIR: u32 = 1 << 3;
    pub const EJECUTAR: u32 = 1 << 4;
    pub const MAPEAR: u32 = 1 << 5;
    pub const ESPERAR: u32 = 1 << 6;
    pub const SENALAR: u32 = 1 << 7;
    pub const SENALAR_PAR: u32 = 1 << 8;
    pub const LEER_PROPIEDADES: u32 = 1 << 9;
    pub const ESCRIBIR_PROPIEDADES: u32 = 1 << 10;
    /// Administrar: crear hijos, terminar, cambiar límites, suspender.
    pub const ADMINISTRAR: u32 = 1 << 11;
    /// Leer y escribir memoria y registros de otro proceso o hilo.
    pub const DEPURAR: u32 = 1 << 12;
    /// Enviar avisos asíncronos a un hilo o proceso.
    pub const AVISAR: u32 = 1 << 13;
    /// Todos los derechos.
    pub const TODOS: u32 = u32::MAX;
    /// Indica en `manija_duplicar` que se conservan los mismos derechos.
    pub const MISMOS: u32 = 1 << 31;
}

/// Señales de un objeto (bits). Cada tipo usa las que le corresponden.
pub mod senales {
    /// Hay datos para leer (canal, puerto, interrupción disparada).
    pub const LEGIBLE: u32 = 1 << 0;
    /// Se puede escribir (canal con espacio).
    pub const ESCRIBIBLE: u32 = 1 << 1;
    /// El otro extremo se cerró (canal, par de eventos).
    pub const PAR_CERRADO: u32 = 1 << 2;
    /// El proceso o hilo terminó; el grupo quedó sin procesos.
    pub const TERMINADO: u32 = 1 << 3;
    /// Evento señalado.
    pub const SENALADO: u32 = 1 << 4;
    /// El temporizador venció.
    pub const VENCIDO: u32 = 1 << 5;
    /// El hilo está suspendido.
    pub const SUSPENDIDO: u32 = 1 << 6;
    /// El hilo está corriendo (no suspendido ni bloqueado en excepción).
    pub const CORRIENDO: u32 = 1 << 7;
    /// El grupo alcanzó su límite blando de memoria; el sistema está bajo presión.
    pub const PRESION_MEMORIA: u32 = 1 << 8;
    /// Falta de memoria crítica (límite duro alcanzado o reserva del núcleo en uso).
    pub const MEMORIA_CRITICA: u32 = 1 << 9;
    /// Evento de energía pendiente (botón, suspensión, reanudación).
    pub const ENERGIA: u32 = 1 << 10;
    /// El aparato dejó de responder (se quitó de su ranura o perdió el enlace).
    /// Se limpia si vuelve el mismo aparato.
    pub const RETIRADO: u32 = 1 << 11;
    /// Se va a expulsar el aparato: su dueño debe dejarlo quieto y soltarlo.
    /// Se limpia si la expulsión se cancela.
    pub const EXPULSION: u32 = 1 << 12;
    /// Bits libres para que los programas los usen en eventos y canales.
    pub const USUARIO_0: u32 = 1 << 24;
    pub const USUARIO_1: u32 = 1 << 25;
    pub const USUARIO_2: u32 = 1 << 26;
    pub const USUARIO_3: u32 = 1 << 27;
    pub const USUARIO_4: u32 = 1 << 28;
    pub const USUARIO_5: u32 = 1 << 29;
    pub const USUARIO_6: u32 = 1 << 30;
    pub const USUARIO_7: u32 = 1 << 31;
    pub const USUARIO_TODAS: u32 = 0xff00_0000;
}

/// Números de las llamadas al núcleo.
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Llamada {
    // --- Manijas y objetos -------------------------------------------------
    /// (manija) -> 0
    ManijaCerrar = 0,
    /// (manija, derechos) -> nueva manija. `derechos::MISMOS` conserva los derechos.
    ManijaDuplicar = 1,
    /// (manija, derechos) -> nueva manija; cierra la original.
    ManijaReemplazar = 2,
    /// (manija, *InfoManija) -> 0
    ManijaInfo = 3,
    /// (manija, senales, plazo) -> señales observadas. Espera a que alguna de
    /// las señales pedidas esté activa.
    ObjetoEsperar = 4,
    /// (*ElementoEspera, cantidad, plazo) -> índice del primero satisfecho.
    /// Cada elemento recibe sus señales observadas.
    ObjetoEsperarVarios = 5,
    /// (objeto, puerto, clave, senales, modo) -> 0. Espera asíncrona: al
    /// cumplirse se encola un `Paquete` en el puerto. `modo`: `modo_espera::*`.
    ObjetoEsperarAsincrono = 6,
    /// (puerto, clave) -> 0. Cancela las esperas asíncronas con esa clave.
    ObjetoCancelarEspera = 7,
    /// (manija, limpiar, poner) -> 0. Cambia señales de usuario de un objeto.
    ObjetoSenalar = 8,
    /// (manija, limpiar, poner) -> 0. Cambia señales de usuario del par.
    ObjetoSenalarPar = 9,
    /// (manija, propiedad, *buf, largo) -> bytes. Ver `propiedad`.
    ObjetoLeerPropiedad = 10,
    /// (manija, propiedad, *buf, largo) -> 0.
    ObjetoEscribirPropiedad = 11,

    // --- Consola, registro y azar ------------------------------------------
    /// (*texto, largo) -> 0. Escribe en la consola del núcleo y en su registro.
    ConsolaEscribir = 16,
    /// (recurso, desde_secuencia, *buf, largo) -> bytes leídos; rdx = siguiente secuencia.
    RegistroLeer = 17,
    /// (*buf, largo) -> 0. Bytes del generador aleatorio criptográfico del núcleo.
    AzarObtener = 18,
    /// (*datos, largo) -> 0. Agrega entropía al generador.
    AzarAgregar = 19,

    // --- Tiempo -------------------------------------------------------------
    /// () -> nanosegundos monotónicos.
    RelojMonotonico = 24,
    /// () -> nanosegundos desde 1970-01-01 00:00:00 UTC.
    RelojPared = 25,
    /// (recurso, nanosegundos_desde_1970) -> 0. Fija la hora de pared.
    RelojParedFijar = 26,
    /// (recurso, ppb) -> 0. Corrige la velocidad del reloj de pared en partes por mil millones.
    RelojParedAjustar = 27,
    /// (plazo) -> 0. Duerme hasta el plazo.
    Dormir = 28,
    /// (opciones, hilo, numero_aviso) -> manija temporizador. Con
    /// `TEMPORIZADOR_AVISA`, cada vencimiento envía el aviso `numero_aviso` al
    /// hilo (manija con derecho `AVISAR`) además de activar `VENCIDO`.
    TemporizadorCrear = 29,
    /// (temporizador, plazo, holgura_ns) -> 0.
    TemporizadorArmar = 30,
    /// (temporizador) -> 0.
    TemporizadorCancelar = 31,
    /// () -> dirección de la página de tiempo de solo lectura de este proceso;
    /// rdx = manija de memoria de solo lectura con esa página, para mapearla en
    /// otra parte (por ejemplo en la zona huésped).
    ///
    /// El núcleo además deja en `IA32_TSC_AUX` el número de CPU (lo leen
    /// `rdtscp` y `rdpid`), permite `rdtsc` en modo usuario y habilita
    /// `rdfsbase`/`wrfsbase` y sus pares de GS.
    PaginaTiempo = 32,

    // --- Procesos, hilos y grupos ------------------------------------------
    /// (grupo, *ArgumentosProceso) -> manija proceso; rdx = manija espacio raíz.
    ProcesoCrear = 40,
    /// (proceso, hilo, entrada, pila, arg0, arg1) -> 0. Arranca el primer hilo.
    ProcesoIniciar = 41,
    /// (codigo) -> no vuelve.
    ProcesoSalir = 42,
    /// (proceso, codigo) -> 0. Termina otro proceso.
    ProcesoTerminar = 43,
    /// (proceso, direccion, *buf, largo) -> bytes. Requiere DEPURAR.
    ProcesoLeerMemoria = 44,
    /// (proceso, direccion, *buf, largo) -> bytes. Requiere DEPURAR.
    ProcesoEscribirMemoria = 45,
    /// (proceso, memoria, desplazamiento, largo) -> 0. Registra el ELF del
    /// programa para traducir direcciones a nombres al mostrar sus fallos.
    ProcesoSimbolos = 46,
    /// (proceso, opciones) -> manija canal de excepciones del proceso.
    /// `opciones`: `EXCEPCIONES_DEPURADOR` toma el canal de depurador, que ve
    /// cada excepción antes que cualquier otro manejador. Orden de entrega: manejador de avisos del
    /// propio hilo (si lo tiene), depurador, hilo, proceso, grupos de adentro hacia afuera.
    /// Si nadie la resuelve, el proceso termina y su fallo se muestra completo.
    ProcesoCanalExcepciones = 47,
    /// (proceso, *InfoProceso) -> 0.
    ProcesoInfo = 48,

    /// (proceso, *nombre, largo) -> manija hilo (creado, sin arrancar).
    HiloCrear = 56,
    /// (hilo, entrada, pila, arg0, arg1) -> 0.
    HiloIniciar = 57,
    /// () -> no vuelve.
    HiloSalir = 58,
    /// () -> 0. Cede el procesador.
    HiloCeder = 59,
    /// (hilo, clase, valor) -> 0. Ver `ClasePlanificacion`.
    HiloPrioridad = 60,
    /// (hilo, *mascara_cpus, largo) -> 0.
    HiloAfinidad = 61,
    /// (hilo, tipo_estado, *buf, largo) -> 0. El hilo debe estar suspendido o
    /// detenido en una excepción. `tipo_estado`: `ESTADO_GENERAL`, `ESTADO_VECTORIAL`, `ESTADO_DEPURACION`.
    HiloLeerEstado = 62,
    /// (hilo, tipo_estado, *buf, largo) -> 0.
    HiloEscribirEstado = 63,
    /// (hilo) -> manija Suspension. El hilo queda suspendido mientras exista.
    HiloSuspender = 64,
    /// (hilo, *InfoHilo) -> 0.
    HiloInfo = 65,
    /// () -> manija del hilo actual con todos los derechos (nueva manija).
    HiloActual = 66,
    /// () -> manija del proceso actual.
    ProcesoActual = 67,
    /// (hilo) -> manija canal de excepciones de ese hilo.
    HiloCanalExcepciones = 68,

    /// (padre, opciones) -> manija grupo.
    GrupoCrear = 72,
    /// (grupo, limite, valor) -> 0. Ver `limite`.
    GrupoLimite = 73,
    /// (grupo, codigo) -> 0. Termina todos los procesos del grupo y sus hijos.
    GrupoTerminar = 74,
    /// (grupo, *InfoGrupo) -> 0.
    GrupoInfo = 75,
    /// (grupo) -> manija canal de excepciones de los procesos del grupo.
    GrupoCanalExcepciones = 76,

    // --- Avisos asíncronos y modo huésped ---------------------------------
    /// (entrada, pila_alterna, tamano_pila) -> 0. Instala el manejador de
    /// avisos del hilo actual. `entrada == 0` lo quita: entonces los avisos
    /// quedan pendientes, interrumpen las esperas con `Interrumpido` y se leen
    /// con `AvisoPendientes` y `AvisoTomar`.
    ///
    /// Todas las esperas del núcleo (`Dormir`, `FutexEsperar`, `ObjetoEsperar*`,
    /// `PuertoEsperar`, `CanalLlamar`, `InterrupcionEsperar`) terminan con
    /// `Interrumpido` si llega un aviso no enmascarado; la comprobación se hace
    /// bajo el candado de la cola de espera, así que ningún aviso se pierde.
    /// Los hilos nacen con todos los avisos enmascarados.
    AvisoConfigurar = 80,
    /// (bloquear, desbloquear) -> 0; rdx = máscara anterior. Máscaras de 64 bits.
    AvisoMascara = 81,
    /// (hilo, numero, dato) -> 0. Envía un aviso a un hilo. Requiere AVISAR.
    AvisoEnviar = 82,
    /// (proceso, numero, dato) -> 0. Lo entrega a un hilo del proceso que no lo bloquee.
    AvisoEnviarProceso = 83,
    /// (*MarcoAviso) -> no vuelve: restaura el estado guardado en el marco.
    AvisoVolver = 84,
    /// () -> 0; rdx = máscara de avisos pendientes del hilo.
    AvisoPendientes = 85,
    /// (*EstadoHuesped, opciones) -> `SalidaHuesped`. Entra en modo huésped con
    /// los registros del estado; al salir (llamada, excepción, aviso o
    /// expulsión) el hilo vuelve a la instrucción siguiente a esta llamada con
    /// `rax` = `SalidaHuesped` y el estado huésped guardado en la misma estructura.
    ///
    /// Reglas:
    /// - Si al entrar hay un aviso no enmascarado o una expulsión pendientes,
    ///   sale al instante sin correr el huésped.
    /// - Mientras corre el huésped solo está mapeada la zona huésped del espacio
    ///   (más el núcleo); la zona anfitriona no existe para él.
    /// - Las excepciones del huésped que el núcleo no resuelve solo (fallos de
    ///   página por demanda, copia al escribir y paginadores sí los resuelve)
    ///   salen siempre al anfitrión; nunca van al canal de excepciones.
    /// - En `Llamada`, `rip` ya apunta a la instrucción siguiente a `syscall`
    ///   y `rflags` es el valor que la instrucción dejó en `r11`.
    /// - `opciones`: `HUESPED_VECTORIAL_PROPIO` hace que el núcleo guarde y
    ///   restaure el estado vectorial del huésped en `area_vectorial`; sin ella,
    ///   anfitrión y huésped comparten los registros vectoriales.
    HuespedEntrar = 86,
    /// (hilo) -> 0. Obliga a un hilo en modo huésped a salir (con
    /// `SalidaHuesped::Expulsado`), también si espera a que se resuelva un
    /// fallo de página del huésped (el acceso se repite en la próxima entrada).
    /// Si el hilo no está en modo huésped, la expulsión queda pendiente y su
    /// próxima entrada sale al instante; no lo despierta de una espera. Vale
    /// para hilos de otros procesos; sobre uno terminado es `EstadoIncorrecto`.
    /// Varias expulsiones sin consumir cuentan como una.
    HuespedExpulsar = 87,
    /// (mascara) -> número de aviso. Consume de forma atómica el aviso
    /// pendiente de menor número dentro de `mascara` (aunque esté bloqueado);
    /// `NoEncontrado` si no hay. `rdx` = dato del aviso.
    AvisoTomar = 88,
    /// (inicio, fin, reparo) -> 0. Registra un rango de código del proceso: si
    /// una instrucción en `[inicio, fin)` produce un fallo de página que no se
    /// puede resolver, el núcleo continúa en `reparo` con `rax = -DireccionInvalida`
    /// en vez de entregar una excepción. Hasta 16 rangos por proceso; `reparo == 0` quita el rango.
    /// Vale para cualquier fallo de página sin resolver (sin región, sin
    /// permiso, paginador que falla, sin memoria), también del código anfitrión
    /// sobre la zona huésped. Es de cada proceso: los que comparten zona
    /// anfitriona lo registra cada uno para sí. No vale para el código huésped.
    RangoReparo = 89,

    // --- Memoria ------------------------------------------------------------
    /// (tamano, opciones) -> manija memoria. `opciones`: `MEMORIA_REDIMENSIONABLE`.
    MemoriaCrear = 96,
    /// (memoria, *buf, desplazamiento, largo) -> 0.
    MemoriaLeer = 97,
    /// (memoria, *buf, desplazamiento, largo) -> 0.
    MemoriaEscribir = 98,
    /// (memoria) -> tamaño.
    MemoriaTamano = 99,
    /// (memoria, tamano) -> 0.
    MemoriaRedimensionar = 100,
    /// (memoria, operacion, desplazamiento, largo) -> 0. Ver `OperacionMemoria`.
    MemoriaOperar = 101,
    /// (memoria, opciones, desplazamiento, largo) -> manija memoria hija.
    /// `opciones`: `CLON_COPIA_AL_ESCRIBIR` o `CLON_REBANADA` (comparte páginas).
    MemoriaClonar = 102,
    /// (memoria, politica_cache) -> 0. Ver `Cache`.
    MemoriaCache = 103,
    /// (recurso, fisica, largo) -> manija memoria sobre memoria física (MMIO, framebuffer).
    MemoriaFisica = 104,
    /// (dominio, largo, opciones) -> manija memoria físicamente contigua.
    MemoriaContigua = 105,
    /// (memoria, desplazamiento, largo) -> bytes que ocupan las páginas de ese rango: las que
    /// tienen marco y las guardadas en un respaldo. Las que nunca se tocaron no cuentan.
    MemoriaOcupada = 106,

    /// (espacio, opciones, desplazamiento_en_espacio, memoria, desplazamiento, largo) -> dirección.
    /// `opciones` combina `mapeo::*`. Sin `mapeo::FIJA`, el núcleo elige la
    /// dirección (aleatoria) y `desplazamiento_en_espacio` es una sugerencia (0 = ninguna).
    EspacioMapear = 112,
    /// (espacio, direccion, largo) -> 0.
    EspacioDesmapear = 113,
    /// (espacio, direccion, largo, permisos) -> 0. `permisos` combina `mapeo::LEER/ESCRIBIR/EJECUTAR`.
    EspacioProteger = 114,
    /// (espacio, operacion, direccion, largo) -> 0. Ver `OperacionMemoria`.
    EspacioOperar = 115,
    /// (espacio, direccion, *InfoRegion) -> 0. Región que contiene la dirección.
    EspacioConsultar = 116,
    /// (espacio, direccion, largo) -> bytes residentes de lo mapeado en ese rango.
    EspacioResidentes = 117,

    /// (opciones) -> manija paginador.
    PaginadorCrear = 120,
    /// (paginador, puerto, clave, tamano, opciones) -> manija memoria cuyo
    /// contenido provee el paginador. Las peticiones llegan como paquetes al puerto.
    PaginadorCrearMemoria = 121,
    /// (paginador, memoria, desplazamiento, largo, memoria_fuente, desplazamiento_fuente) -> 0.
    /// Entrega páginas: las mueve de la memoria fuente a la memoria paginada.
    PaginadorProveer = 122,
    /// (paginador, memoria, operacion, desplazamiento, largo, dato) -> 0. Ver `OperacionPaginador`.
    PaginadorOperar = 123,

    // --- Esperas rápidas sobre una dirección --------------------------------
    /// (direccion, valor_esperado, plazo, dueno) -> 0. Duerme si `*direccion == valor_esperado`.
    /// `dueno` es la manija del hilo que tiene el candado (0 = ninguno) y
    /// activa la herencia de prioridad.
    FutexEsperar = 128,
    /// (direccion, cantidad, nuevo_dueno) -> despertados. Con `nuevo_dueno` != 0
    /// transfiere la herencia al hilo despertado.
    FutexDespertar = 129,
    /// (direccion, despertar, direccion_destino, mover, valor_esperado) -> despertados + movidos.
    FutexMover = 130,
    /// (direccion) -> 0. Marca la dirección como compartida entre procesos:
    /// las esperas sobre ella se identifican por objeto de memoria y desplazamiento.
    /// Sin marcar, una dirección se identifica por la zona de memoria donde está:
    /// los procesos que comparten zona anfitriona se encuentran en ella sin
    /// marcarla. La marca es de la zona (vale para todos los que la comparten) y
    /// se va al desmapear la dirección. Hasta 4096 por zona.
    FutexCompartido = 131,

    // --- Canales, puertos y eventos ---------------------------------------
    /// () -> manija; rdx = manija del otro extremo.
    CanalCrear = 136,
    /// (canal, *bytes, largo, *ManijaEnMensaje, cantidad_manijas) -> 0.
    /// Las manijas se verifican todas antes de enviar: o viajan todas o ninguna.
    CanalEscribir = 137,
    /// (canal, *bytes, capacidad, *ManijaEnMensaje, capacidad_manijas) -> bytes; rdx = manijas.
    /// Cada `ManijaEnMensaje` recibida trae la manija nueva, su tipo y sus derechos.
    /// Si la capacidad no alcanza, devuelve `BuferChico` sin consumir el mensaje
    /// y rdx = (manijas << 32) | bytes necesarios.
    CanalLeer = 138,
    /// (canal, *LlamadaCanal, plazo) -> bytes recibidos; rdx = manijas recibidas.
    /// Escribe y espera la respuesta con el mismo identificador de transacción.
    CanalLlamar = 139,
    /// (opciones) -> manija puerto.
    PuertoCrear = 144,
    /// (puerto, *Paquete, capacidad, plazo) -> cantidad de paquetes (al menos 1).
    PuertoEsperar = 145,
    /// (puerto, *Paquete) -> 0. Encola un paquete de usuario.
    PuertoEncolar = 146,
    /// () -> manija evento.
    EventoCrear = 152,
    /// () -> manija; rdx = manija del par.
    ParEventosCrear = 153,

    // --- Aparatos y plataforma ---------------------------------------------
    /// (recurso, indice, *InfoAparato) -> 0. Enumera los aparatos PCI.
    AparatoEnumerar = 160,
    /// (recurso, segmento_bus_disp_func) -> manija aparato. Lo entrega en exclusiva.
    AparatoObtener = 161,
    /// (aparato, desplazamiento, ancho) -> valor. Lee el espacio de configuración.
    AparatoConfigLeer = 162,
    /// (aparato, desplazamiento, ancho, valor) -> 0.
    AparatoConfigEscribir = 163,
    /// (aparato, numero_bar) -> manija memoria (MMIO); rdx = tamaño. Para BAR de
    /// puertos E/S habilita esos puertos al proceso y devuelve 0.
    AparatoBar = 164,
    /// (aparato, modo, indice) -> manija interrupción. `modo`: `ModoInterrupcion`.
    AparatoInterrupcion = 165,
    /// (aparato o aparato ACPI) -> manija dominio DMA (aislado por la IOMMU).
    AparatoDominioDma = 166,
    /// (aparato, habilitar) -> 0. Habilita o quita el acceso del aparato al bus (bus master).
    AparatoBusMaestro = 167,
    /// (aparato) -> 0. Reinicia el aparato (reinicio a nivel de función si lo admite).
    AparatoReiniciar = 168,
    /// (aparato, modo) -> cantidad de vectores disponibles en ese modo.
    AparatoCapacidadInterrupciones = 169,

    /// (dominio, memoria, desplazamiento, largo, permisos_opciones_capacidad, *direcciones_bus) -> manija fijación.
    /// `r8` empaca: bits 0..8 = permisos (`mapeo::LEER|ESCRIBIR`), bits 8..32 =
    /// opciones (`FIJAR_CONTIGUO`), bits 32..64 = capacidad del arreglo de
    /// direcciones. Fija las páginas, las mapea en la IOMMU y escribe las
    /// direcciones de bus (una por página, o una sola si `FIJAR_CONTIGUO`).
    DominioFijar = 170,
    /// (interrupcion, plazo) -> instante del disparo.
    InterrupcionEsperar = 176,
    /// (interrupcion) -> 0. Confirma la interrupción y la vuelve a habilitar.
    InterrupcionConfirmar = 177,
    /// (interrupcion, puerto, clave) -> 0. Cada disparo encola un paquete.
    InterrupcionVincular = 178,
    /// (interrupcion, *mascara_cpus, largo) -> 0. Afinidad del vector.
    InterrupcionAfinidad = 179,
    /// (recurso, *PlataformaInterrupcion) -> manija interrupción (líneas ISA, SCI, GPE…).
    InterrupcionPlataforma = 180,
    /// (recurso, puerto_inicio, cantidad, habilitar) -> 0. Puertos E/S para este proceso.
    PuertosEs = 184,
    /// (recurso, *InfoPantalla) -> manija memoria del framebuffer del firmware.
    PantallaObtener = 185,
    /// (recurso, *firma4, indice, *buf, largo) -> bytes de la tabla ACPI (o `BuferChico` con el tamaño en rdx).
    AcpiTabla = 186,
    /// (recurso, *ruta, largo_ruta, *argumentos, *resultado, largo_resultado) -> bytes.
    /// Evalúa un objeto del espacio de nombres ACPI. Ver `ValorAcpi`.
    AcpiEvaluar = 187,
    /// (recurso, tipo) -> manija recurso derivado con solo esa parte. Ver `TipoRecurso`.
    RecursoDerivar = 188,

    // --- Energía --------------------------------------------------------------
    /// (recurso) -> no vuelve.
    EnergiaApagar = 192,
    /// (recurso) -> no vuelve.
    EnergiaReiniciar = 193,
    /// (recurso, *Suspension) -> 0 tras reanudar.
    EnergiaSuspender = 194,
    /// (recurso, *PoliticaFrecuencia) -> 0.
    EnergiaFrecuencia = 195,
    /// (recurso, *InfoEnergia) -> 0.
    EnergiaInfo = 196,
    /// (recurso) -> manija evento con `senales::ENERGIA`; los eventos se leen con `EnergiaEventos`.
    EnergiaEventosObtener = 197,
    /// (recurso) -> máscara de `evento_energia` pendientes (y los limpia).
    EnergiaEventos = 198,
    /// (recurso, puerto, clave) -> 0. Las notificaciones del AML que no son botones
    /// ni tapa llegan a ese puerto como paquetes `NOTIFICACION_ACPI` con esa clave.
    /// Un nuevo registro reemplaza al anterior.
    EnergiaNotificaciones = 199,

    // --- Mediciones, contadores y depuración --------------------------------
    /// (recurso, cpu, *MedicionesCpu) -> 0.
    MedicionesCpu = 208,
    /// (recurso, *MedicionesSistema) -> 0.
    MedicionesSistema = 209,
    /// (recurso, *ConfigContadores) -> manija contadores (PMU) de un hilo o CPU.
    ContadoresCrear = 210,
    /// (contadores, *valores, cantidad) -> 0.
    ContadoresLeer = 211,
    /// (contadores, habilitar) -> 0.
    ContadoresControlar = 212,
    /// (recurso, categorias) -> 0. Activa puntos de traza del núcleo.
    TrazaControlar = 213,
    /// (recurso, cpu, *buf, largo) -> bytes de eventos de traza.
    TrazaLeer = 214,

    // --- Virtualización --------------------------------------------------------
    /// (recurso) -> manija máquina virtual.
    MaquinaCrear = 224,
    /// (maquina, memoria, desplazamiento, direccion_invitado, largo, permisos) -> 0.
    MaquinaMapear = 225,
    /// (maquina, direccion_invitado, largo) -> 0.
    MaquinaDesmapear = 226,
    /// (maquina, tipo_trampa, direccion, largo, puerto, clave) -> 0. Accesos que salen a modo usuario.
    MaquinaTrampa = 227,
    /// (maquina, entrada) -> manija procesador virtual (ligado al hilo que lo crea).
    ProcesadorVirtualCrear = 228,
    /// (procesador, *SalidaInvitado) -> 0. Corre el invitado hasta la próxima salida.
    ProcesadorVirtualCorrer = 229,
    /// (procesador, tipo_estado, *buf, largo) -> 0.
    ProcesadorVirtualLeerEstado = 230,
    /// (procesador, tipo_estado, *buf, largo) -> 0.
    ProcesadorVirtualEscribirEstado = 231,
    /// (procesador, vector) -> 0. Inyecta una interrupción.
    ProcesadorVirtualInterrumpir = 232,

    // --- Variables de UEFI (NVRAM) ---------------------------------------------
    // Todas piden un recurso `TipoRecurso::VariablesEfi` (o el raíz) y pasan por
    // los servicios de ejecución de UEFI. Ver `NombreVariableEfi` y `variable_efi`.
    /// (recurso, *NombreVariableEfi, *buf, largo) -> bytes; rdx = atributos.
    /// Si no cabe: `BuferChico` con el tamaño en rdx.
    EfiVariableLeer = 233,
    /// (recurso, *NombreVariableEfi, atributos, *datos, largo) -> 0. Crea o
    /// reemplaza (o agrega, con `variable_efi::AGREGAR`) la variable.
    EfiVariableEscribir = 234,
    /// (recurso, *NombreVariableEfi anterior, *nombre_u16, capacidad_u16, *GuidEfi) -> largo del nombre.
    /// Enumera: con `largo_nombre = 0` en la anterior da la primera; escribe el
    /// nombre siguiente (en unidades UTF-16, sin el 0 final) y su GUID.
    /// `NoEncontrado` al terminar; si no cabe, `BuferChico` con las unidades en rdx.
    EfiVariableSiguiente = 235,
    /// (recurso, *NombreVariableEfi) -> 0. Borra la variable.
    EfiVariableBorrar = 236,
    /// (recurso, atributos, *InfoVariablesEfi) -> 0. Espacio del almacén para
    /// variables con esos atributos (`QueryVariableInfo`).
    EfiVariablesInfo = 237,

    // --- Depuración del núcleo -------------------------------------------------
    /// (recurso, *PruebaDepurador) -> 0. Pone, dispara y quita en la CPU que
    /// llama puntos de parada del núcleo (de software, de ejecución y de
    /// escritura) y un paso a paso, sobre una función y un dato propios de la
    /// prueba, sin detener la máquina. Exige un recurso `Mediciones`.
    DepuradorProbar = 238,

    // --- Carga de programas y paso de manijas ------------------------------------
    /// (proceso, memoria, desplazamiento, largo, *ProgramaCargado) -> 0. Carga en
    /// el espacio del proceso el ELF static-pie que ocupa `[desplazamiento,
    /// desplazamiento + largo)` de `memoria`, con las mismas reglas con que el
    /// núcleo carga `inicio`: base aleatoria, reubicaciones `R_X86_64_RELATIVE`
    /// aplicadas, W^X, RELRO, pila de 1 MiB y página de tiempo; registra el ELF
    /// como sus símbolos. En un proceso con huésped todo queda en la zona
    /// anfitriona. La memoria que ocupa la paga el grupo del proceso cargado, no
    /// el de quien llama. No crea ni arranca hilos. Pide `ESCRIBIR`
    /// sobre el proceso y `LEER` sobre la memoria. `largo` 0 es
    /// `ArgumentoInvalido`; un rango fuera de la memoria o de más de
    /// `MAX_BYTES_PROGRAMA`, `FueraDeRango`; un ELF que no se puede cargar (también
    /// uno con intérprete o bibliotecas), `FormatoInvalido` (el motivo queda en el
    /// registro del núcleo). Ver la convención «Arranque de hilos y programas».
    ProcesoCargar = 239,
    /// (proceso, manija, derechos) -> manija dentro de ese proceso. Mueve una
    /// manija propia (`TRANSFERIR`) a la tabla del proceso (`ESCRIBIR`; puede no
    /// haber arrancado), con los mismos derechos (`derechos::MISMOS`) o menos
    /// (si no son un subconjunto, `SinDerechos`). Si falla, la manija sigue en
    /// la tabla propia con el mismo valor. Con un proceso que comparte la tabla
    /// (`PROCESO_MANIJAS_COMPARTIDAS`) solo cambia el valor de la manija.
    ProcesoDarManija = 240,

    // --- Avisos de aparatos -------------------------------------------------------
    /// (recurso, puerto, clave) -> generación actual. Suscribe el puerto a los
    /// avisos de aparatos (paquetes `paquete::APARATO`). La suscripción dura lo
    /// que dura el puerto.
    AparatoEventos = 241,

    // --- Seguridad ---------------------------------------------------------------
    // `SeguridadLeer`, `SeguridadSuscribir`, `SeguridadInfo` y `SeguridadProbar`
    // piden un recurso `TipoRecurso::Seguridad` (o el raíz). Ver
    // `EventoSeguridad`, `evento_seguridad`, `InfoSeguridad` y `prueba_seguridad`.
    /// (recurso, desde, *EventoSeguridad, capacidad) -> eventos copiados; rdx =
    /// secuencia desde la que seguir. Copia los eventos del anillo de seguridad
    /// del núcleo con secuencia `>= desde`, del más viejo al más nuevo; si
    /// `desde` es más viejo que lo que queda, empieza por el más viejo que queda
    /// (el salto de secuencia dice cuántos se perdieron).
    SeguridadLeer = 242,
    /// (recurso, puerto, clave) -> secuencia del próximo evento. Suscribe el
    /// puerto (`ESCRIBIR`) a los eventos de seguridad: un paquete
    /// `paquete::SEGURIDAD` por evento. La suscripción dura lo que dura el puerto.
    SeguridadSuscribir = 243,
    /// (recurso, *InfoSeguridad) -> 0. Estado de las protecciones del núcleo
    /// (pila sombra, canarios, volcado) y de los contadores de eventos.
    SeguridadInfo = 244,
    /// (recurso, prueba, argumento) -> resultado de la prueba (`prueba_seguridad::*`).
    /// Comprueba en la máquina real una protección del núcleo sin detenerla;
    /// las pruebas que provocan un fallo del núcleo a propósito exigen además
    /// la opción de arranque `probar_fallo`.
    SeguridadProbar = 245,
    /// (hilo, *InfoPilaSombra) -> 0. Pila sombra de usuario del hilo (`LEER`).
    HiloPilaSombra = 246,
    // --- Errores de hardware (memoria, MCA y PCIe) ---------------------------------
    /// (recurso, *ContadoresErrores) -> 0. Contadores de errores de memoria
    /// (por canal y DIMM), de los demás bancos de machine check y de PCIe (AER),
    /// y si la memoria tiene ECC. Pide un recurso `ErroresHardware`.
    ErroresContadores = 248,
    /// (recurso, puerto, clave) -> generación actual. Suscribe el puerto a los
    /// avisos de errores de memoria y de machine check (`paquete::ERROR_MEMORIA`).
    /// La suscripción dura lo que dura el puerto.
    ErroresSuscribir = 249,
    /// (recurso, dirección, *EstadoAer) -> 0. Estado de los errores de PCIe
    /// (AER) de la función con esa dirección (como `InfoAparato::direccion`).
    /// `NoEncontrado` si no está en el registro de funciones.
    ErroresAer = 250,
    /// (aparato, puerto, clave) -> generación actual. El dueño de un aparato
    /// suscribe un puerto (`ESCRIBIR`) a los errores de PCIe de su aparato
    /// (`paquete::APARATO` con `evento_aparato::ERROR_CORREGIBLE`,
    /// `ERROR_NO_CORREGIBLE` y `RECUPERACION`). Pide `LEER` sobre el aparato.
    /// Dura lo que dura la entrega.
    AparatoErrores = 251,
    // --- Ahorro de energía de los enlaces PCIe (ASPM) ------------------------------
    /// (recurso, politica, *EnlaceAspm, capacidad) -> cantidad de enlaces. Pide
    /// un recurso con la parte `Energia`. Con `politica_aspm::CONSULTAR` solo lee;
    /// con otra política la aplica a todos los enlaces PCIe (los dos extremos de
    /// cada uno) y después lee. Escribe hasta `capacidad` `EnlaceAspm` (el estado
    /// ya aplicado) y devuelve cuántos enlaces hay. Una política desconocida es
    /// `ArgumentoInvalido`; si un enlace no se pudo dejar como se pedía, la
    /// llamada termina igual con todos y devuelve `Hardware` (el registro del
    /// núcleo dice cuál y por qué).
    EnergiaAspm = 252,

    // --- Hibernación (S4) ------------------------------------------------------------
    // Todas piden un recurso con la parte `Hibernacion`. El formato de la imagen
    // y de su partición está en `comun::hibernacion`; el orden de uso, en la
    // declaración `hibernacion`.
    /// (recurso, *PeticionHibernacion, *InfoHibernacion) -> 0. Avisa a los
    /// programas (`evento_energia::SUSPENDIENDO`), congela todos los procesos
    /// salvo el que llama y los de `PeticionHibernacion::procesos`, toma la
    /// instantánea atómica de toda la memoria en uso con las CPU detenidas y
    /// vuelve con `estado_hibernacion::TOMADA` y la imagen lista para
    /// `HibernacionLeer`. Si la máquina se restaura desde esa imagen, la misma
    /// llamada vuelve otra vez, en el sistema restaurado, con
    /// `estado_hibernacion::RESTAURADA` (todo ya descongelado y la imagen
    /// liberada). `capacidad` 0 (no hay partición de hibernación) es
    /// `NoEncontrado`; una imagen que no cabe, `FueraDeRango`; poca memoria
    /// libre para la copia, `SinMemoria`; otra hibernación o una suspensión
    /// en curso, `Ocupado`. Si el proceso que la preparó termina, o se cierra
    /// la última manija del recurso con que la pidió, sin `HibernacionTerminar`,
    /// el núcleo la cancela solo y descongela todo.
    HibernacionPreparar = 253,
    /// (recurso, desplazamiento, *buf, largo) -> bytes copiados de la imagen
    /// desde `desplazamiento` (0 al llegar al final). Solo con una imagen tomada.
    HibernacionLeer = 254,
    /// (recurso, modo) -> 0. `modo_hibernacion::CANCELAR` libera la imagen y
    /// descongela todo; `ENTRAR` entra a S4 (o apaga si el firmware no declara
    /// `\_S4`) y `APAGAR` apaga (S5): esas dos no vuelven si funcionan y exigen
    /// que la imagen se haya leído entera al menos una vez (`EstadoIncorrecto`
    /// si no).
    HibernacionTerminar = 255,

    // --- Estadísticas del núcleo ----------------------------------------------------
    // Árbol de nodos con nombre que reúne las mediciones del núcleo; los valores
    // se calculan al leer. Piden un recurso `TipoRecurso::Estadisticas` (o el
    // raíz). El formato de lo que entregan está en `comun::estadisticas`.
    /// (recurso, *ruta, largo_ruta, *buf, largo) -> bytes escritos; rdx = cantidad
    /// de hijos. Lista los hijos del nodo `ruta` (UTF-8, segmentos separados por
    /// `/`, sin `/` al principio ni al final; la ruta vacía es la raíz). Cada hijo
    /// se escribe como `banderas: u8`, `largo_nombre: u8` y el nombre
    /// (`estadisticas::bandera_hijo`). Si no cabe: `BuferChico` con los bytes
    /// necesarios en rdx. Ruta mal formada: `ArgumentoInvalido`; sin ese nodo:
    /// `NoEncontrado`; algo que el núcleo no pudo leer sin esperar a un candado:
    /// `DebeEsperar` (se vuelve a pedir).
    EstadisticasListar = 256,
    /// (recurso, *ruta, largo_ruta, *buf, largo) -> bytes escritos. Lee el valor
    /// del nodo `ruta`, calculado en ese momento y escrito como valor tipado
    /// (`estadisticas::tipo_valor`: nada, entero, texto o lista). Mismos errores
    /// que `EstadisticasListar`; un nodo sin valor devuelve el valor `Nada`.
    EstadisticasLeer = 257,

    // --- Transporte del depurador del núcleo en modo usuario -----------------------
    // Un programa con un recurso `TipoRecurso::Depuracion` (o el raíz) se vuelve
    // el transporte del depurador del núcleo: los bytes del protocolo remoto de
    // gdb o del monitor pasan por él además del puerto serie. Ver
    // `modo_depurador` y la declaración `depurador`.
    /// (recurso, modo, *clave, capacidad_clave) -> manija
    /// `TransporteDepuracion`. `modo` es `modo_depurador::MONITOR` o
    /// `modo_depurador::GDB` (otro valor: `ArgumentoInvalido`), con el bit
    /// `modo_depurador::RED` si el transporte va a salir por la red: entonces
    /// solo se conecta si el usuario encendió la depuración por red con la
    /// opción de arranque `depuracion_red=<clave>` (si no, `NoEncontrado`), la
    /// clave se escribe en `*clave` (`capacidad_clave` de al menos
    /// `MAX_CLAVE_DEPURACION_RED`; si no, `ArgumentoInvalido`) y su largo
    /// vuelve en `rdx`. Sin el bit los dos últimos argumentos no se usan y
    /// `rdx` vale 0. Un solo transporte a la vez: si ya hay uno, `YaExiste`;
    /// si el núcleo ya cayó, `EstadoIncorrecto`. Cerrar la última manija lo
    /// desconecta (y quita los puntos de parada si el depurador no estaba
    /// encendido por opción).
    DepuracionConectar = 258,
    /// (transporte, *entrada, largo_entrada, *salida, capacidad_salida,
    /// espera_ns) -> bytes escritos en `salida`; rdx = bytes de `entrada` que
    /// el núcleo tomó. Entrega al depurador los bytes de `entrada` (hasta
    /// `MAX_INTERCAMBIO_DEPURACION`; lo que no cabe se vuelve a mandar) y saca
    /// los que el depurador tiene para el otro lado. Con la máquina en marcha
    /// el núcleo atiende ahí mismo los paquetes completos; durante una parada
    /// por el transporte los atiende la CPU detenida. Si no hay salida espera
    /// hasta `espera_ns` (a lo más 100 ms) a que la haya. Cada llamada cuenta
    /// como señal de vida: durante una parada, 3 s sin ninguna hacen que el
    /// depurador vuelva al puerto serie. Pide `LEER` y `ESCRIBIR` sobre el
    /// transporte; si ya no es el transporte conectado, `ParCerrado`.
    DepuracionIntercambiar = 259,

    // --- Respaldo de la memoria anónima (intercambio) -------------------------------
    // Un programa con un recurso `TipoRecurso::RespaldoMemoria` (o el raíz) guarda
    // las páginas anónimas frías que el núcleo le entrega y las devuelve cuando
    // alguien las toca. El núcleo da el mecanismo (qué páginas llevan tiempo sin
    // usarse, sacarlas, volver a ponerlas); dónde se guardan y cuándo se empieza
    // lo decide ese programa. Ver `respaldo` y las declaraciones `memoria` y
    // `respaldo`.
    /// (recurso, puerto, clave, ranuras, prioridad) -> manija `Respaldo`. Ofrece
    /// `ranuras` lugares de una página cada uno. El núcleo encola en `puerto` un
    /// `paquete::RESPALDO` cuando pasa de no haber pedidos a haberlos. Se usa
    /// primero el respaldo de mayor `prioridad` con lugar.
    RespaldoCrear = 260,
    /// (respaldo, *PedidoRespaldo, cantidad, *buf, largo_buf) -> pedidos
    /// entregados (0 si no hay). El contenido del pedido `i` de guardar se copia
    /// en `buf[i * 4096 ..]`; `largo_buf` es de al menos `cantidad * 4096`.
    RespaldoTomar = 261,
    /// (respaldo, *ResultadoRespaldo, cantidad, *buf, largo_buf) -> 0. Termina
    /// pedidos tomados. Para un pedido de cargar que salió bien, la página viene
    /// en `buf[i * 4096 ..]`. Un guardado que falló deja la página en memoria; una
    /// carga que falló da el error al que la esperaba.
    RespaldoCompletar = 262,
    /// (respaldo, *InfoRespaldo) -> 0.
    RespaldoInfo = 263,
    /// (respaldo) -> 0. Deja de recibir páginas y pide de vuelta todas las que
    /// tiene; al terminar activa `senales::SENALADO` en el respaldo.
    RespaldoRetirar = 264,
    /// (recurso, *PoliticaRespaldo) -> 0. Fija la política del núcleo.
    RespaldoPolitica = 265,
    /// (recurso, objetivo, paginas) -> páginas que se pidió guardar. Saca hasta
    /// `paginas` páginas frías de un `Proceso` o de un `Grupo` (0 = de todos)
    /// aunque no haya presión.
    RespaldoExpulsar = 266,
    /// (recurso, proceso, excluir) -> 0. Las páginas de un proceso excluido nunca
    /// van a un respaldo (los que atienden el respaldo y su camino al disco).
    RespaldoExcluir = 267,

    /// (recurso, memoria, desplazamiento, *InfoPantalla) -> 0. El dueño de la
    /// pantalla (recurso `Pantalla`) le dice al núcleo que ahora se ve otra
    /// superficie: `memoria` es la memoria física de un BAR del aparato y
    /// `desplazamiento`, dónde empieza en ella. La consola y la pantalla de
    /// fallos dibujan ahí desde entonces. Con `memoria` = 0 vuelve a la
    /// superficie que dejó el firmware.
    PantallaCambiar = 268,
    /// (recurso de reloj) -> 0. Escribe la hora de pared (UTC, redondeada al
    /// segundo) en el RTC, que la conserva con la máquina apagada.
    RelojParedGuardar = 269,

    // --- Ancla: las protecciones de la base ------------------------------------------
    // El núcleo se protege de los programas aunque tengan el recurso raíz
    // (W^X, su memoria, sus puertos, sus registros). Un recurso
    // `TipoRecurso::Ancla` (o el raíz) puede levantar esas protecciones para
    // un proceso (D-032). Ver `proteccion_base` y la declaración `nucleo-ancla`.
    /// (recurso, proceso o 0 = el que llama) -> máscara levantada; rdx = las
    /// que este núcleo sabe levantar.
    AnclaInfo = 270,
    /// (recurso, proceso o 0 = el que llama, máscara) -> máscara anterior. La
    /// nueva reemplaza a la anterior; no la heredan los procesos que cree.
    AnclaLevantar = 271,
    /// (recurso, cpu, registro) -> 0; rdx = valor. Pide `REGISTROS` levantada.
    /// Un registro que no existe es `Hardware`, sin fallo del núcleo.
    MsrLeer = 272,
    /// (recurso, cpu, registro, valor) -> 0. Pide `REGISTROS` levantada.
    MsrEscribir = 273,

    /// () -> columnas; rdx = filas de la consola del núcleo donde corre el
    /// texto (`NoEncontrado` sin pantalla). Cambian si cambia la pantalla.
    ConsolaInfo = 274,

    // --- Grabación de mediciones ------------------------------------------------------
    // Los formatos están en `comun::medicion`.
    /// (clave, valor, *bytes, largo) -> 1 si se está grabando, 0 si no (y no hace
    /// nada). Cualquier programa puede anotar, hasta `medicion::MAX_NOTA` bytes.
    MedicionAnotar = 275,
    /// (recurso, cpu, *buf, largo) -> bytes de registros enteros de esa CPU, que
    /// no se vuelven a entregar; rdx = los perdidos por falta de lugar desde
    /// que se encendió. Apagada, entrega lo que quedó. `EstadoIncorrecto` si no hay
    /// dónde se grabe.
    MedicionLeer = 276,
    /// (recurso, *[u64; 2], cantidad) -> cuántas escribió: por cada lugar de
    /// `medicion::cuenta`, las veces y los ns en total, desde que se encendió y
    /// entre todas las CPU.
    MedicionLlamadas = 277,
    /// (recurso, que) -> número de la grabación en curso, 0 si queda apagada. `que`
    /// es una de `medicion::orden`. Repetir lo que ya está no cambia nada;
    /// `Ocupado` si otro la está cambiando.
    MedicionEncender = 299,

    // --- El procesador -------------------------------------------------------------
    /// (cpu, *InfoProcesador) -> 0. Qué es la CPU `cpu`: fabricante, modelo,
    /// microarquitectura, cachés, TLB, topología y microcódigo. `FueraDeRango`
    /// si no hay tantas en línea.
    ProcesadorInfo = 288,
    /// (índice, *AtaqueProcesador) -> cantidad de ataques. Cómo queda esta
    /// máquina ante cada ataque de ejecución especulativa y qué opción de
    /// arranque lo apaga. `FueraDeRango` pasado el último.
    ProcesadorAtaques = 289,
    // --- Aparatos que solo describe ACPI (formatos en `crate::aparatos_acpi`) ----------
    /// (recurso, indice, *InfoAparatoAcpi) -> 0; rdx = cantidad. El índice 0
    /// vuelve a leer la lista; fuera de rango es `NoEncontrado`.
    AcpiAparatoInfo = 278,
    /// (recurso, *ruta, largo) -> manija del aparato. Un solo dueño a la vez.
    AcpiAparatoAbrir = 279,
    /// (aparato, *PedidoEvaluar) -> bytes del resultado. `BuferChico` con el
    /// tamaño en rdx: el método ya se ejecutó.
    AcpiAparatoEvaluar = 280,
    /// (aparato, clase, indice, *buf, largo) -> según `clase_recurso`.
    AcpiAparatoRecurso = 281,
    /// (aparato, orden, a, b, c) -> según `orden`.
    AcpiAparatoOperar = 282,
    /// (aparato, espacio) -> manija de un canal por donde llegan los accesos
    /// del AML a ese espacio que son de este aparato. Cerrarlo deja de atender.
    AcpiEspacioAtender = 283,
    /// (recurso, *InfoReposoActivo) -> 0.
    AcpiReposoInfo = 284,
    /// (recurso, `operacion_ec::*`, direccion, valor, mascara) -> el byte leído
    /// (o el que había antes de escribir). El controlador embebido lo atiende el
    /// núcleo: cada operación entra entera, con el mismo cerrojo que el AML.
    /// `NoSoportado` si el equipo no tiene. Pide un recurso `Acpi`.
    AcpiEc = 294,
    /// (recurso, *buf, largo) -> bytes de las estructuras SMBIOS 3 del firmware
    /// (o `BuferChico` con el tamaño en rdx). `NoEncontrado` sin tabla. Pide un
    /// recurso `Acpi`.
    EquipoSmbios = 295,
    /// (recurso, recurso de puertos, *nombre, largo, *operaciones, cantidad)
    /// -> 0. Hace seguidas unas lecturas y escrituras de puertos de 8 bits
    /// (`operacion_puerto`) sin que el AML entre en medio, y solo si nadie
    /// tiene tomado el mutex `nombre` del aparato del controlador embebido
    /// (`Ocupado` si lo tiene: se reintenta). Para lo que el firmware protege
    /// con un mutex suyo. `NoEncontrado` sin ese mutex. Pide un recurso `Acpi`
    /// y uno de `PuertosEs`.
    AcpiPuertosConEc = 296,
    // --- Energía medida y memoria por nodo ---------------------------------------------
    /// (recurso, operación, cpu, *dato) -> 0. `operacion_energia::LEER` escribe un
    /// `MedicionEnergia`; `LIMITAR` lee un `LimitePotencia` y lo aplica al paquete
    /// de esa CPU; `RESIDENCIAS` escribe un `ResidenciasEnergia`.
    EnergiaMediciones = 290,
    /// (manija, modo, nodos) -> 0. De qué nodos de memoria sale lo que pide un hilo
    /// (derecho `ESCRIBIR_PROPIEDADES`; manija 0: el hilo que llama) o las páginas
    /// nuevas de un objeto de memoria (derecho `ESCRIBIR`). `modo` es de `politica_nodos`; `nodos`, una máscara.
    MemoriaPolitica = 291,
    // --- Conexión en caliente y recursos de los aparatos ------------------------------
    /// (recurso, `operacion_ranura::*`, índice o dirección, *InfoRanura, plazo,
    /// opciones `RANURA_*`) -> 0. `ENUMERAR` recibe el índice y escribe la ranura
    /// (`NoEncontrado` al terminar); las demás reciben `InfoRanura::direccion` y
    /// escriben cómo quedó (el puntero puede ser 0). `APAGAR` y `EXPULSAR` avisan
    /// antes a los dueños (`senales::EXPULSION` y `PEDIDO_EXPULSION`) y esperan
    /// hasta `plazo` (60 s como mucho) a que suelten: si no, `Ocupado` y todo
    /// sigue como estaba, salvo con `RANURA_FORZAR`. Pide un recurso `Aparatos`.
    AparatoRanura = 285,
    /// (recurso, dirección, bar, tamaño, *InfoBarRedimensionable) -> 0. Con tamaño
    /// 0 solo consulta. Con otro, cambia el tamaño del BAR (Resizable BAR) de una
    /// función sin entregar y le vuelve a repartir lugar; `Ocupado` si alguien
    /// usa la función o algo que habría que mover, `SinRecursos` si no cabe (queda
    /// como estaba). Pide un recurso `Aparatos`.
    AparatoBarTamano = 286,
    /// (recurso, dirección, cantidad, *InfoFuncionesVirtuales) -> 0. Deja en
    /// `cantidad` las funciones virtuales (SR-IOV) de una función física:
    /// las nuevas llegan como `NUEVO` y se entregan como cualquiera; 0 las quita
    /// (`Ocupado` si alguna está en uso). `CONSULTAR_VIRTUALES` solo lee. Pide un
    /// recurso `Aparatos`.
    AparatoVirtuales = 287,
    // --- Dentro de una máquina virtual ------------------------------------------------
    /// (recurso, `operacion_anfitrion::*`, a, b, c) -> según la operación. Lo que
    /// un controlador de modo usuario pide al anfitrión y solo puede hacer el
    /// núcleo. Fuera de una máquina virtual, `NoSoportado`. Pide un recurso
    /// `Anfitrion`.
    Anfitrion = 292,
    /// (recurso, `objetos_anfitrion::*`, a, *[u32; 4]) -> valor. Como `Anfitrion`,
    /// para las operaciones que entregan manijas: las escribe en el arreglo, con 0
    /// en las que no usa.
    AnfitrionObjetos = 293,
    // --- Memoria que un aparato lee sin pasar por la IOMMU ----------------------------
    /// (aparato, memoria contigua, desplazamiento, largo) -> dirección física del
    /// comienzo. Para lo que un coprocesador del propio aparato lee por fuera de
    /// la IOMMU (el PSP de la NPU de AMD). Pide la manija del aparato (derecho
    /// `ESCRIBIR`) y la de una memoria contigua (derecho `LEER`): solo dice dónde
    /// está lo que quien llama ya tiene. `NoSoportado` si no es contigua.
    AparatoDireccionFisica = 297,
    /// (aparato, volvio) -> 0. Para el aparato que se reinicia con sus propios
    /// registros y al hacerlo pierde su configuración PCI, con sus BAR. Con 0,
    /// antes de pedírselo: revoca sus interrupciones, apaga su bus maestro y guarda
    /// la configuración, también la de las demás funciones del mismo dispositivo.
    /// Con 1, después: espera a que conteste y la repone. La memoria de sus BAR ya
    /// entregada sigue valiendo; mientras tanto no se toca.
    AparatoReinicioPropio = 298,
}

/// Cantidad de entradas de la tabla de llamadas (mayor número + 1).
pub const CANTIDAD_LLAMADAS: usize = 300;

/// Bytes que se toman o se entregan como mucho en un `DepuracionIntercambiar`.
pub const MAX_INTERCAMBIO_DEPURACION: usize = 8192;

impl Llamada {
    pub const fn numero(self) -> u64 {
        self as u64
    }
}

/// Modos de `ObjetoEsperarAsincrono`.
pub mod modo_espera {
    /// Un solo paquete, la primera vez que alguna señal pedida está activa; luego se borra.
    pub const UNA_VEZ: u32 = 0;
    /// Nivel: hay un paquete encolado mientras alguna señal pedida siga activa.
    /// Al sacarlo del puerto, si las señales siguen activas, se vuelve a encolar.
    pub const NIVEL: u32 = 1;
    /// Borde: un paquete en cada transición de ninguna señal pedida activa a alguna activa.
    pub const BORDE: u32 = 2;
    /// Actividad: un paquete en cada activación de una señal pedida, aunque ya
    /// estuviera activa (cada mensaje nuevo en un canal, cada disparo). Si ya hay
    /// un paquete de esta espera sin sacar, se suma en `datos[1]` (cuenta).
    pub const ACTIVIDAD: u32 = 3;
}

/// Opciones de `ProcesoCrear`.
pub const PROCESO_CON_HUESPED: u32 = 1 << 0;
/// La zona anfitriona se comparte con el proceso `anfitrion` (mismas tablas de
/// esa zona): todos los procesos huésped de una personalidad ven la misma.
pub const PROCESO_ANFITRION_COMPARTIDO: u32 = 1 << 1;
/// Con `PROCESO_ANFITRION_COMPARTIDO`: el proceso usa la misma tabla de
/// manijas que `anfitrion`, así que una manija vale igual en todos los
/// procesos que la comparten. Las manijas se cobran al grupo del proceso que
/// creó la tabla. Un proceso cuenta como usuario de la tabla desde que arranca
/// (el que la creó, desde que nace) hasta que termina; con el último se
/// cierran todas las manijas y los que no llegaron a arrancar ya no pueden.
pub const PROCESO_MANIJAS_COMPARTIDAS: u32 = 1 << 2;

/// Argumentos de `ProcesoCrear`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ArgumentosProceso {
    /// Nombre UTF-8 (puntero y largo, hasta 32 bytes).
    pub nombre: u64,
    pub largo_nombre: u64,
    pub opciones: u32,
    /// Manija del proceso cuya zona anfitriona se comparte (`PROCESO_ANFITRION_COMPARTIDO`).
    pub anfitrion: Manija,
    /// Zona huésped en entradas del nivel superior de la tabla de páginas
    /// (cada una cubre 512 GiB): `[ranura_inicio, ranura_fin)` dentro de 0..256.
    /// Ambas en 0 = la mitad baja del espacio de usuario (`disposicion::HUESPED_FIN`).
    /// Con el inicio mayor que el fin dan la vuelta: la zona huésped es
    /// `[0, ranura_fin)` y `[ranura_inicio, 256)`, y la anfitriona queda en medio.
    pub ranura_huesped_inicio: u32,
    pub ranura_huesped_fin: u32,
}

/// Mayor tamaño del ELF que acepta `ProcesoCargar` (el núcleo lo copia
/// entero a su memoria mientras lo valida y lo carga).
pub const MAX_BYTES_PROGRAMA: u64 = 256 << 20;

/// Opciones de `TemporizadorCrear`.
pub const TEMPORIZADOR_AVISA: u32 = 1 << 0;

/// Opciones de `MemoriaCrear`.
pub const MEMORIA_REDIMENSIONABLE: u32 = 1 << 0;

/// Opciones de `MemoriaClonar`.
pub const CLON_COPIA_AL_ESCRIBIR: u32 = 1 << 0;
pub const CLON_REBANADA: u32 = 1 << 1;

/// Opciones de `MemoriaContigua`: por debajo de 4 GiB, para aparatos que solo
/// direccionan 32 bits (sin IOMMU, la dirección de bus es la física).
pub const CONTIGUA_BAJA: u32 = 1 << 0;
/// Opciones de `MemoriaContigua`: por debajo de 2 GiB, para aparatos de 31 bits.
/// Va sola, no con `CONTIGUA_BAJA`.
pub const CONTIGUA_BAJA_2G: u32 = 1 << 1;

/// Opciones de `DominioFijar`.
pub const FIJAR_CONTIGUO: u32 = 1 << 0;

/// Opciones y permisos de `EspacioMapear` / `EspacioProteger`.
pub mod mapeo {
    pub const LEER: u32 = 1 << 0;
    pub const ESCRIBIR: u32 = 1 << 1;
    pub const EJECUTAR: u32 = 1 << 2;
    /// La dirección es exacta; falla si se pisa otra región.
    pub const FIJA: u32 = 1 << 3;
    /// La dirección es exacta y reemplaza lo que hubiera.
    pub const FIJA_REEMPLAZAR: u32 = 1 << 4;
    /// Confirma (llena) todas las páginas al mapear.
    pub const CONFIRMAR: u32 = 1 << 5;
    /// La región crece hacia abajo con los fallos justo debajo de ella (pilas).
    pub const CRECE_ABAJO: u32 = 1 << 6;
    /// Mapear en la zona huésped (procesos con huésped).
    pub const ZONA_HUESPED: u32 = 1 << 7;
    pub const PERMISOS: u32 = LEER | ESCRIBIR | EJECUTAR;
}

/// Operaciones sobre rangos de memoria (`MemoriaOperar`, `EspacioOperar`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperacionMemoria {
    /// Llena las páginas del rango.
    Confirmar = 1,
    /// Descarta el contenido: las páginas vuelven a leerse como cero (o del paginador).
    Descartar = 2,
    /// Fija las páginas en memoria (no se recuperan).
    Bloquear = 3,
    /// Quita la fijación.
    Desbloquear = 4,
    /// Pide al núcleo que precargue el rango (sugerencia).
    Precargar = 5,
    /// Avisa que el rango no se usará pronto: sus páginas limpias se pueden recuperar.
    NoNecesario = 6,
    /// Vacía la caché de datos del rango (para aparatos sin coherencia).
    VaciarCache = 7,
    /// Pone a cero el rango.
    Cero = 8,
}

/// Política de caché de un objeto de memoria.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cache {
    /// Memoria normal con caché de escritura diferida.
    Normal = 0,
    /// Sin caché (registros de aparatos).
    SinCache = 1,
    /// Combinación de escrituras (framebuffer).
    CombinarEscrituras = 2,
    /// Escritura directa.
    EscrituraDirecta = 3,
}

/// Operaciones de `PaginadorOperar`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperacionPaginador {
    /// El paginador no pudo proveer el rango: los hilos que esperan reciben un error
    /// (`dato` = código de `Error`).
    Fallar = 1,
    /// El rango quedó escrito en su respaldo: sus páginas vuelven a estar limpias.
    Escrito = 2,
    /// Pide la lista de páginas sucias (llegan como paquetes `PAGINADOR_SUCIAS`).
    ConsultarSucias = 3,
    /// Descarta páginas limpias del rango (el respaldo cambió).
    Invalidar = 4,
}

/// Clases de planificación (`HiloPrioridad`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClasePlanificacion {
    /// Tiempo real con prioridad fija, primero en llegar primero en salir.
    /// `valor` = prioridad 1..=99 (mayor gana).
    TiempoRealFifo = 0,
    /// Tiempo real con prioridad fija y turnos rotativos. `valor` = 1..=99.
    TiempoRealRotativo = 1,
    /// Reparto proporcional. `valor` = amabilidad -20..=19 (menor recibe más).
    Normal = 2,
    /// Por lotes: reparto proporcional sin preferencia de latencia. `valor` = amabilidad.
    Lotes = 3,
    /// Solo cuando no hay nada más que correr.
    Inactivo = 4,
}

/// Límites de un grupo (`GrupoLimite`).
pub mod limite {
    /// Bytes de memoria: al pasar el límite blando el grupo recibe `PRESION_MEMORIA`.
    pub const MEMORIA_BLANDO: u32 = 1;
    /// Bytes de memoria: no se entrega memoria por encima (los fallos reciben un aviso de falta).
    pub const MEMORIA_DURO: u32 = 2;
    pub const HILOS: u32 = 3;
    pub const MANIJAS: u32 = 4;
    pub const PROCESOS: u32 = 5;
    /// Tiempo de procesador por periodo, en partes por mil de una CPU (1000 = una CPU entera).
    pub const CPU_CUOTA: u32 = 6;
    /// Peso relativo del grupo en el reparto proporcional (por defecto 1024).
    pub const CPU_PESO: u32 = 7;
}

/// Tipos de estado de hilo (`HiloLeerEstado` / `HiloEscribirEstado`).
pub const ESTADO_GENERAL: u32 = 0;
pub const ESTADO_VECTORIAL: u32 = 1;
pub const ESTADO_DEPURACION: u32 = 2;

/// Modos de interrupción de un aparato.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoInterrupcion {
    /// Línea INTx compartida (por el IOAPIC).
    Linea = 0,
    Msi = 1,
    MsiX = 2,
}

/// Partes del recurso raíz (`RecursoDerivar`).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoRecurso {
    Raiz = 0,
    Aparatos = 1,
    PuertosEs = 2,
    MemoriaFisica = 3,
    Energia = 4,
    Acpi = 5,
    Reloj = 6,
    Registro = 7,
    Mediciones = 8,
    Interrupciones = 9,
    Virtualizacion = 10,
    Pantalla = 11,
    /// Variables de UEFI (NVRAM): `EfiVariable*`.
    VariablesEfi = 12,
    /// Registro de eventos de seguridad y pruebas de las protecciones: `Seguridad*`.
    Seguridad = 13,
    /// Errores de hardware: `ErroresContadores`, `ErroresSuscribir`, `ErroresAer`.
    ErroresHardware = 14,
    /// Hibernación (S4): `Hibernacion*`.
    Hibernacion = 15,
    /// Estadísticas del núcleo: `EstadisticasListar` y `EstadisticasLeer`.
    Estadisticas = 16,
    /// Transporte del depurador del núcleo: `DepuracionConectar`.
    Depuracion = 17,
    /// Respaldo de la memoria anónima: `Respaldo*`.
    RespaldoMemoria = 18,
    /// Levantar las protecciones de la base: `Ancla*`, `Msr*`.
    Ancla = 19,
    /// Lo de dentro de una máquina virtual: `Anfitrion*`.
    Anfitrion = 20,
}

/// GUID de proveedor de una variable de UEFI, con la disposición de
/// `EFI_GUID` (los tres primeros campos en little-endian, como en memoria).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GuidEfi {
    pub datos1: u32,
    pub datos2: u16,
    pub datos3: u16,
    pub datos4: [u8; 8],
}

impl GuidEfi {
    pub const fn nuevo(datos1: u32, datos2: u16, datos3: u16, datos4: [u8; 8]) -> GuidEfi {
        GuidEfi { datos1, datos2, datos3, datos4 }
    }
}

/// Nombre completo de una variable de UEFI: el nombre en UTF-16 (puntero a
/// `u16` y largo en unidades, sin el 0 final, que lo pone el núcleo) y el GUID
/// del proveedor.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct NombreVariableEfi {
    pub nombre: u64,
    pub largo_nombre: u64,
    pub guid: GuidEfi,
}

/// Espacio del almacén de variables (`EfiVariablesInfo`), en bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoVariablesEfi {
    /// Espacio total para variables con esos atributos.
    pub almacen_maximo: u64,
    /// Lo que queda libre.
    pub almacen_libre: u64,
    /// Tamaño máximo de una sola variable (nombre y datos).
    pub variable_maxima: u64,
}

const _: () = {
    assert!(core::mem::size_of::<GuidEfi>() == 16);
    assert!(core::mem::size_of::<NombreVariableEfi>() == 32);
    assert!(core::mem::size_of::<InfoVariablesEfi>() == 24);
};

/// Variables de UEFI: atributos, GUID conocidos y límites de la interfaz.
pub mod variable_efi {
    use super::GuidEfi;

    /// `EFI_VARIABLE_NON_VOLATILE`: se guarda en la memoria del firmware y
    /// sobrevive al apagado.
    pub const NO_VOLATIL: u32 = 0x01;
    /// `EFI_VARIABLE_BOOTSERVICE_ACCESS`.
    pub const ACCESO_ARRANQUE: u32 = 0x02;
    /// `EFI_VARIABLE_RUNTIME_ACCESS`: visible después de salir del firmware.
    /// Sin este atributo la variable no se puede leer ni escribir desde aquí.
    pub const ACCESO_EJECUCION: u32 = 0x04;
    /// `EFI_VARIABLE_HARDWARE_ERROR_RECORD`.
    pub const REGISTRO_ERROR_HARDWARE: u32 = 0x08;
    /// `EFI_VARIABLE_AUTHENTICATED_WRITE_ACCESS` (obsoleto en UEFI).
    pub const ESCRITURA_AUTENTICADA: u32 = 0x10;
    /// `EFI_VARIABLE_TIME_BASED_AUTHENTICATED_WRITE_ACCESS`: los datos llevan
    /// delante la firma que exige el firmware.
    pub const ESCRITURA_AUTENTICADA_TIEMPO: u32 = 0x20;
    /// `EFI_VARIABLE_APPEND_WRITE`: agrega los datos al final en vez de reemplazar.
    pub const AGREGAR: u32 = 0x40;
    /// `EFI_VARIABLE_ENHANCED_AUTHENTICATED_ACCESS`.
    pub const ACCESO_AUTENTICADO_MEJORADO: u32 = 0x80;
    /// Atributos que define UEFI; el núcleo rechaza los demás bits.
    pub const CONOCIDOS: u32 = 0xFF;
    /// Atributos de una variable común de los programas: no volátil y visible
    /// en el arranque y después.
    pub const COMUN: u32 = NO_VOLATIL | ACCESO_ARRANQUE | ACCESO_EJECUCION;

    /// Largo máximo de un nombre, en unidades UTF-16 sin el 0 final.
    pub const MAX_NOMBRE: usize = 1024;
    /// Tamaño máximo de los datos de una variable que se acepta.
    pub const MAX_DATOS: usize = 128 * 1024;

    /// `EFI_GLOBAL_VARIABLE`: variables que define UEFI (`BootOrder`, `Boot####`,
    /// `Timeout`, `SecureBoot`…).
    pub const GUID_GLOBAL: GuidEfi =
        GuidEfi::nuevo(0x8BE4_DF61, 0x93CA, 0x11D2, [0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C]);
}

/// Registros generales de un hilo de x86_64.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RegistrosGenerales {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub rsp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rip: u64,
    pub rflags: u64,
    pub fs_base: u64,
    pub gs_base: u64,
}

/// Registros de depuración de un hilo.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RegistrosDepuracion {
    pub dr0: u64,
    pub dr1: u64,
    pub dr2: u64,
    pub dr3: u64,
    pub dr6: u64,
    pub dr7: u64,
}

/// Motivo de un aviso entregado al manejador de avisos.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotivoAviso {
    /// Aviso enviado por `AvisoEnviar` o `AvisoEnviarProceso`.
    Aviso = 0,
    /// Excepción del procesador en el propio hilo.
    Excepcion = 1,
    /// Falta de memoria al resolver un fallo de página.
    SinMemoria = 2,
    /// El paginador no pudo proveer una página.
    PaginadorFallo = 3,
}

/// Bit del testigo de aviso que el núcleo deja en la pila sombra de usuario
/// al entregar un aviso: en la palabra `ssp - 8` escribe `ssp |
/// TESTIGO_AVISO_PILA_SOMBRA` (`ssp` = puntero de la pila sombra del código
/// interrumpido) y el manejador empieza con el puntero en el testigo. El bit
/// 63 hace que no sea una dirección de retorno válida. `AvisoVolver` exige
/// encontrar el testigo arriba de todo (el manejador debe estar equilibrado:
/// cada `call` con su `ret`), lo borra y deja el puntero en `ssp`; si no
/// está, `ArgumentoInvalido`. Solo con la pila sombra de usuario encendida.
pub const TESTIGO_AVISO_PILA_SOMBRA: u64 = 1 << 63;

/// Marco que el núcleo deja en la pila (o en la pila alterna) al entregar un
/// aviso. El manejador recibe su dirección en `rdi`. Para volver, se llama a
/// `AvisoVolver` con la dirección del marco (el programa puede modificar los
/// registros guardados antes de volver). Con pila sombra de usuario, ver
/// `TESTIGO_AVISO_PILA_SOMBRA`.
#[repr(C, align(64))]
#[derive(Clone, Copy, Debug)]
pub struct MarcoAviso {
    pub motivo: MotivoAviso,
    /// Número de aviso (1..=63; las máscaras son de 64 bits y el bit 0 no se
    /// usa) si `motivo == Aviso`; vector si es una excepción. Una personalidad
    /// con más señales usa un número como despertador y lleva sus propias colas.
    pub numero: u32,
    /// Dato del remitente (aviso), código de error (excepción).
    pub dato: u64,
    /// Dirección del fallo (CR2) en fallos de página.
    pub direccion: u64,
    /// Identificador del hilo que envió el aviso (0 si lo generó el núcleo).
    pub remitente: u64,
    /// Máscara de avisos que estaba activa antes de entrar al manejador.
    pub mascara_anterior: u64,
    pub registros: RegistrosGenerales,
    /// Tamaño del área de estado vectorial (XSAVE) que sigue al marco, alineada a 64.
    pub tamano_vectorial: u32,
    pub _relleno: u32,
}

/// Motivo de salida del modo huésped (`HuespedEntrar` vuelve con este valor en `rax`).
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SalidaHuesped {
    /// El huésped ejecutó `syscall`.
    Llamada = 0,
    /// El huésped produjo una excepción (vector y código en el estado).
    Excepcion = 1,
    /// Llegó un aviso al hilo.
    Aviso = 2,
    /// Otro hilo lo expulsó con `HuespedExpulsar`.
    Expulsado = 3,
}

/// Opciones de `HuespedEntrar`.
pub const HUESPED_VECTORIAL_PROPIO: u32 = 1 << 0;
/// Carga `depuracion` mientras corre el huésped (y devuelve `dr6` al salir).
pub const HUESPED_DEPURACION: u32 = 1 << 1;

/// Motivo de un fallo de página que sale del huésped.
pub mod motivo_fallo {
    pub const NINGUNO: u32 = 0;
    /// No hay región mapeada en la dirección.
    pub const NO_MAPEADO: u32 = 1;
    /// La región no permite el acceso.
    pub const PERMISO: u32 = 2;
    /// No hubo memoria para resolverlo.
    pub const SIN_MEMORIA: u32 = 3;
    /// El paginador no pudo proveer la página.
    pub const PAGINADOR: u32 = 4;
}

/// Estado de un huésped. Vive en memoria del anfitrión; `HuespedEntrar` lo lee
/// y, al salir, el núcleo escribe ahí el estado del huésped.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoHuesped {
    pub registros: RegistrosGenerales,
    /// Vector de la excepción si la salida fue por excepción.
    pub vector: u32,
    /// `motivo_fallo::*` en fallos de página.
    pub motivo_fallo: u32,
    pub codigo_error: u64,
    /// CR2 en fallos de página.
    pub direccion_fallo: u64,
    /// Registros de depuración del huésped (con `HUESPED_DEPURACION`).
    pub depuracion: RegistrosDepuracion,
    /// Área XSAVE del huésped, alineada a 64 (con `HUESPED_VECTORIAL_PROPIO`).
    pub area_vectorial: u64,
    pub tamano_area_vectorial: u64,
}

/// Elemento de `ObjetoEsperarVarios`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ElementoEspera {
    pub manija: Manija,
    pub senales: u32,
    pub observadas: u32,
    pub _relleno: u32,
}

/// Tipos de paquete de un puerto.
pub mod paquete {
    /// Encolado por un programa con `PuertoEncolar`.
    pub const USUARIO: u32 = 0;
    /// Una espera asíncrona se cumplió (`datos[0]` = señales observadas, `datos[1]` = cuenta).
    pub const SENAL: u32 = 1;
    /// Disparo de una interrupción vinculada (`datos[0]` = instante).
    pub const INTERRUPCION: u32 = 2;
    /// Petición de un paginador: leer (`datos[0]` = memoria, `[1]` = desplazamiento, `[2]` = largo).
    pub const PAGINADOR_LEER: u32 = 3;
    /// Primera escritura sobre páginas limpias de un paginador (mismos datos).
    pub const PAGINADOR_ESCRIBIR: u32 = 4;
    /// La memoria paginada ya no tiene manijas ni mapeos (`datos[0]` = memoria).
    pub const PAGINADOR_CERRADA: u32 = 5;
    /// Rango sucio informado tras `ConsultarSucias`.
    pub const PAGINADOR_SUCIAS: u32 = 6;
    /// Acceso de un invitado atrapado por `MaquinaTrampa`.
    pub const TRAMPA_INVITADO: u32 = 7;
    /// Notificación del AML (`EnergiaNotificaciones`): `datos[0]` = valor |
    /// segmentos << 8 | truncada << 16; `datos[1..4]` = los últimos segmentos de
    /// la ruta, 4 bytes cada uno, de izquierda a derecha.
    pub const NOTIFICACION_ACPI: u32 = 8;
    /// Aviso de aparatos (`AparatoEventos`): `datos[0]` = `evento_aparato::*` |
    /// dirección << 32 (como `InfoAparato::direccion`); `datos[1]` = generación
    /// (crece de a uno con cada aviso: un salto dice que se perdieron avisos);
    /// `datos[2]` = fabricante | aparato << 16 | detalle << 32; `datos[3]` =
    /// identificador del proceso (`ENTREGADO`, `SOLTADO`) o 0.
    pub const APARATO: u32 = 9;
    /// Error de memoria o de otro banco de machine check (`ErroresSuscribir`):
    /// `datos[0]` = `error_memoria::*` (clase) | banco << 8 | canal << 16 |
    /// DIMM << 24 | CPU << 32 | HardwareID del bloque (de `MCA_IPID`) << 48
    /// (canal y DIMM = `error_memoria::DESCONOCIDO` si no es de un controlador
    /// de memoria o no se sabe); `datos[1]` = generación (crece de a uno: un
    /// salto dice que se perdieron avisos); `datos[2]` = dirección física del
    /// sistema, o `error_memoria::SIN_DIRECCION` si no se pudo traducir;
    /// `datos[3]` = `MCA_STATUS` (o `MCA_DESTAT`) crudo.
    pub const ERROR_MEMORIA: u32 = 10;
    /// Evento de seguridad (`SeguridadSuscribir`): `datos[0]` = `evento_seguridad::*`
    /// | cpu << 32; `datos[1]` = secuencia del evento (crece de a uno: un salto
    /// dice que se perdieron paquetes; el evento completo se lee con
    /// `SeguridadLeer`); `datos[2]` = identificador del proceso (0 si fue el
    /// núcleo); `datos[3]` = `EventoSeguridad::datos[0]`.
    pub const SEGURIDAD: u32 = 11;
    /// Un respaldo de memoria tiene pedidos por tomar (`RespaldoTomar`);
    /// `datos[0]` = pedidos en ese momento.
    pub const RESPALDO: u32 = 12;
    /// El controlador de unos pines tiene cambios por hacer
    /// (`aparatos_acpi::orden::GPIO_CAMBIO`). Sin datos.
    pub const GPIO: u32 = 25;
}

/// Qué pide el núcleo a un respaldo de memoria (`PedidoRespaldo::tipo`).
pub mod respaldo {
    /// Guardar la página (viene en el búfer) en la ranura.
    pub const GUARDAR: u32 = 1;
    /// Devolver la página que se guardó en la ranura.
    pub const CARGAR: u32 = 2;
    /// La ranura ya no hace falta. No se completa.
    pub const SOLTAR: u32 = 3;
}

/// Un pedido del núcleo a un respaldo (`RespaldoTomar`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PedidoRespaldo {
    /// `respaldo::*`.
    pub tipo: u32,
    pub _relleno: u32,
    /// Lo identifica en `RespaldoCompletar`.
    pub id: u64,
    pub ranura: u64,
}

/// Cómo terminó un pedido (`RespaldoCompletar`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResultadoRespaldo {
    pub id: u64,
    /// 0 si salió bien, o `-(Error)`.
    pub estado: i64,
}

/// Cuentas de un respaldo (`RespaldoInfo`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InfoRespaldo {
    pub ranuras: u64,
    pub ocupadas: u64,
    pub pendientes: u64,
    pub guardadas: u64,
    pub cargadas: u64,
    pub soltadas: u64,
    pub fallos_guardar: u64,
    pub fallos_cargar: u64,
}

/// Política del núcleo para el respaldo (`RespaldoPolitica`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoliticaRespaldo {
    /// Milésimas de la memoria libre por debajo de las que se empieza a sacar.
    pub empezar_milesimas: u32,
    /// Milésimas de memoria libre a las que se deja de sacar.
    pub parar_milesimas: u32,
    /// 0..=200: cuánto se prefiere sacar anónimas (200) en vez de páginas limpias
    /// de memorias paginadas (0 = anónimas solo si no queda otra cosa).
    pub preferencia_anonimas: u32,
    /// Pedidos de guardar en vuelo como mucho.
    pub maximo_en_vuelo: u32,
    /// Páginas vecinas que se piden de vuelta junto con la que se tocó.
    pub lectura_adelantada: u32,
    pub _relleno: u32,
}

/// Tipos de `InfoProcesador::tipo_nucleo`.
pub struct TipoNucleo;

impl TipoNucleo {
    /// Todos los núcleos son iguales.
    pub const UNICO: u8 = 0;
    pub const RENDIMIENTO: u8 = 1;
    pub const EFICIENTE: u8 = 2;
}

/// Una caché de un procesador.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CacheProcesador {
    pub nivel: u8,
    /// 1 datos, 2 instrucciones, 3 las dos.
    pub tipo: u8,
    /// Bytes por línea.
    pub linea: u16,
    /// Vías (65535 = asociativa entera; 0 = no se sabe).
    pub vias: u16,
    /// Hilos que la comparten como mucho.
    pub hilos: u16,
    /// Tamaño (0 = la fila está vacía).
    pub kib: u32,
}

/// Lo que es una CPU (`ProcesadorInfo`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoProcesador {
    pub fabricante: [u8; 12],
    /// CPUID 1 EAX.
    pub firma: u32,
    /// Nombre de marca y de microarquitectura, terminados en 0 o llenos.
    pub marca: [u8; 48],
    pub microarquitectura: [u8; 32],
    pub familia: u16,
    pub modelo: u8,
    pub paso: u8,
    pub microcodigo: u32,
    /// ID del APIC y lugar en la topología. `complejo` numera los grupos que
    /// comparten la última caché.
    pub apic: u32,
    pub hilo: u32,
    pub nucleo: u32,
    pub complejo: u32,
    pub paquete: u32,
    pub nodo: u32,
    /// Entradas de TLB para páginas de 4 KiB y de 2 MiB.
    pub tlb_instrucciones: u16,
    pub tlb_datos: u16,
    pub tlb_instrucciones_2m: u16,
    pub tlb_datos_2m: u16,
    pub tlb_segundo_nivel: u16,
    pub tipo_nucleo: u8,
    pub bits_fisicos: u8,
    pub bits_virtuales: u8,
    pub _relleno: [u8; 3],
    /// Componentes de XSAVE que usan los programas.
    pub xcr0: u64,
    pub caches: [CacheProcesador; 8],
}

impl InfoProcesador {
    pub const VACIA: InfoProcesador = InfoProcesador {
        fabricante: [0; 12],
        firma: 0,
        marca: [0; 48],
        microarquitectura: [0; 32],
        familia: 0,
        modelo: 0,
        paso: 0,
        microcodigo: 0,
        apic: 0,
        hilo: 0,
        nucleo: 0,
        complejo: 0,
        paquete: 0,
        nodo: 0,
        tlb_instrucciones: 0,
        tlb_datos: 0,
        tlb_instrucciones_2m: 0,
        tlb_datos_2m: 0,
        tlb_segundo_nivel: 0,
        tipo_nucleo: 0,
        bits_fisicos: 0,
        bits_virtuales: 0,
        _relleno: [0; 3],
        xcr0: 0,
        caches: [CacheProcesador { nivel: 0, tipo: 0, linea: 0, vias: 0, hilos: 0, kib: 0 }; 8],
    };
}

/// Estados de `AtaqueProcesador::estado`.
pub mod estado_ataque {
    pub const NO_AFECTA: u32 = 0;
    pub const MITIGADO: u32 = 1;
    /// Mitigado salvo lo que dice el detalle.
    pub const PARCIAL: u32 = 2;
    pub const VULNERABLE: u32 = 3;
    pub const APAGADO_POR_OPCION: u32 = 4;
}

/// Un ataque de ejecución especulativa (`ProcesadorAtaques`). Los textos son
/// UTF-8 terminados en 0 o llenos.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AtaqueProcesador {
    pub estado: u32,
    pub _relleno: u32,
    pub nombre: [u8; 24],
    /// Opción de arranque que lo apaga con `=no` (vacía si no hay).
    pub opcion: [u8; 16],
    pub detalle: [u8; 144],
}

/// Errores de memoria y de machine check (`paquete::ERROR_MEMORIA`, `ContadoresErrores`).
pub mod error_memoria {
    /// Corregido por el hardware (ECC u otro mecanismo del bloque).
    pub const CORREGIDO: u32 = 1;
    /// Diferido: no corregible, pero el dato dañado quedó marcado y todavía no se usó.
    pub const DIFERIDO: u32 = 2;
    /// No corregido.
    pub const NO_CORREGIDO: u32 = 3;
    /// Canal o DIMM que no se sabe (o el error no es de memoria).
    pub const DESCONOCIDO: u8 = 0xFF;
    /// `datos[2]` cuando la dirección no se pudo traducir a física del sistema.
    pub const SIN_DIRECCION: u64 = u64::MAX;
    /// `ContadoresErrores::ecc`: todavía no se sabe.
    pub const ECC_DESCONOCIDO: u32 = 0;
    /// La memoria no tiene ECC: sus errores no se detectan ni se corrigen.
    pub const ECC_NO: u32 = 1;
    /// Todos los canales en uso tienen ECC.
    pub const ECC_SI: u32 = 2;
    /// Algunos canales en uso tienen ECC y otros no.
    pub const ECC_PARCIAL: u32 = 3;
    /// Canales de memoria que se cuentan como mucho.
    pub const MAX_CANALES: usize = 8;
    /// DIMM por canal que se cuentan (selector de chip / 2).
    pub const DIMM_POR_CANAL: usize = 2;
}

/// Contadores de un canal de memoria (controlador UMC).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ContadorCanal {
    /// Errores corregidos, diferidos y no corregidos por DIMM.
    pub corregidos: [u64; error_memoria::DIMM_POR_CANAL],
    pub diferidos: [u64; error_memoria::DIMM_POR_CANAL],
    pub no_corregidos: [u64; error_memoria::DIMM_POR_CANAL],
    /// Errores del canal sin DIMM conocido.
    pub sin_dimm: u64,
    /// Dirección del último error: física del sistema (o `SIN_DIRECCION`) y
    /// la normalizada del controlador.
    pub ultima_direccion: u64,
    pub ultima_normalizada: u64,
    /// 1 si el canal está en uso, 1 en `ecc` si tiene ECC habilitado.
    pub en_uso: u8,
    pub ecc: u8,
    pub _relleno: [u8; 6],
}

/// Contadores de errores de hardware (`ErroresContadores`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ContadoresErrores {
    /// `error_memoria::ECC_*`.
    pub ecc: u32,
    /// Canales de memoria vistos (por los bancos del controlador de memoria).
    pub canales: u32,
    /// Bancos de machine check por CPU y 1 si el procesador tiene SMCA.
    pub bancos: u32,
    pub smca: u32,
    /// CPU con la vigilancia de machine check configurada.
    pub cpus_configuradas: u32,
    /// 1 si hay interrupción de umbral y de errores diferidos (si no, solo sondeo).
    pub interrupcion_mca: u32,
    pub canal: [ContadorCanal; error_memoria::MAX_CANALES],
    /// Errores de los demás bancos (caché, núcleo, tejido…).
    pub otros_corregidos: u64,
    pub otros_diferidos: u64,
    pub otros_no_corregidos: u64,
    /// Sondeos hechos, interrupciones de umbral o diferidos recibidas y
    /// registros perdidos por cola llena.
    pub sondeos: u64,
    pub interrupciones: u64,
    pub perdidos: u64,
    /// Generación del último aviso `ERROR_MEMORIA`.
    pub generacion: u64,
    /// PCIe (AER): puertos raíz atendidos por el núcleo, errores y recuperaciones.
    pub puertos_aer: u32,
    /// 1 si el firmware cedió el control de AER (`_OSC`) en al menos un puente raíz.
    pub aer_nativo: u32,
    pub aer_corregibles: u64,
    pub aer_no_fatales: u64,
    pub aer_fatales: u64,
    pub aer_recuperados: u64,
    pub aer_perdidos: u64,
}

/// `EstadoAer::interrupcion`.
pub mod interrupcion_aer {
    /// La función no es un puerto raíz atendido (sus errores llegan por su puerto).
    pub const NINGUNA: u8 = 0;
    pub const MSI: u8 = 1;
    pub const MSIX: u8 = 2;
    /// Puerto raíz sin interrupción: se revisa periódicamente.
    pub const SONDEO: u8 = 3;
}

/// Estado de los errores de PCIe de una función (`ErroresAer`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoAer {
    pub direccion: u32,
    /// 1 si tiene la capacidad AER.
    pub presente: u8,
    /// Tipo de puerto PCIe (bits 7:4 de sus capacidades PCIe).
    pub tipo_puerto: u8,
    /// 1 si el núcleo atiende sus errores (el firmware le cedió AER a su puente raíz).
    pub nativo: u8,
    /// `interrupcion_aer::*` (solo para puertos raíz).
    pub interrupcion: u8,
    /// Registros actuales de la capacidad AER.
    pub no_corregibles: u32,
    pub mascara_no_corregibles: u32,
    pub severidad: u32,
    pub corregibles: u32,
    pub mascara_corregibles: u32,
    pub control: u32,
    /// Solo puertos raíz: comando, estado e identificador de origen.
    pub raiz_comando: u32,
    pub raiz_estado: u32,
    pub fuente: u32,
    /// Estado del aparato (capacidad PCIe +0x0A).
    pub estado_aparato: u32,
    pub cabecera: [u32; 4],
    /// Lo último que el núcleo leyó y limpió.
    pub ultimo_corregible: u32,
    pub ultimo_no_corregible: u32,
    pub ultima_cabecera: [u32; 4],
    pub corregibles_vistos: u64,
    pub no_fatales_vistos: u64,
    pub fatales_vistos: u64,
    pub recuperaciones: u64,
    pub perdidas: u64,
}

/// Avisos de aparatos (`paquete::APARATO`).
pub mod evento_aparato {
    /// Una función del registro dejó de responder: se quitó o perdió el enlace.
    /// Detalle 1 = además salió del registro (otro aparato ocupa su lugar, o era
    /// una función virtual que se deshizo): no vuelve.
    pub const RETIRADO: u32 = 1;
    /// Volvió a responder la misma función (mismos identificadores); el núcleo
    /// le restauró la configuración del arranque.
    pub const REGRESO: u32 = 2;
    /// La función se entregó a un proceso (`datos[3]`).
    pub const ENTREGADO: u32 = 3;
    /// El proceso que la tenía la soltó (`datos[3]`).
    pub const SOLTADO: u32 = 4;
    /// Cambió una ranura con conexión en caliente (la dirección es la del puerto):
    /// detalle bit 0 = hay tarjeta, bit 1 = enlace activo.
    pub const RANURA: u32 = 5;
    /// Responde una función que el núcleo no pudo sumar al registro (sin memoria o
    /// sin números de bus; el registro del núcleo dice por qué), con sus
    /// identificadores. No se entrega.
    pub const DESCONOCIDO: u32 = 6;
    /// Dejó de responder una función desconocida avisada antes.
    pub const DESCONOCIDO_RETIRADO: u32 = 7;
    /// Error de PCIe corregido por el enlace (AER): detalle = bits del estado
    /// de errores corregibles que se leyeron y limpiaron.
    pub const ERROR_CORREGIBLE: u32 = 8;
    /// Error de PCIe no corregible (AER): detalle = bits del estado de errores
    /// no corregibles. `datos[3]` = proceso dueño (o 0) | 1 << 63 si es fatal.
    /// Uno fatal sigue con el reinicio del enlace y `RECUPERACION`.
    pub const ERROR_NO_CORREGIBLE: u32 = 9;
    /// Resultado del reinicio del enlace tras un error fatal: detalle 1 = la
    /// función volvió (con la configuración del arranque; si estaba entregada,
    /// sus interrupciones se revocaron), 0 = se perdió (no responde).
    pub const RECUPERACION: u32 = 10;
    /// Una función nueva entró al registro (se conectó algo, o se creó una
    /// función virtual): ya aparece en `AparatoEnumerar` y se puede obtener.
    /// Cada puente se avisa antes de lo que cuelga de él.
    pub const NUEVO: u32 = 11;
    /// Se pidió expulsar la función (botón de la ranura, firmware o
    /// `AparatoRanura`): quien la tenga debe soltarla. `datos[3]` = su dueño o 0.
    pub const PEDIDO_EXPULSION: u32 = 12;
    /// La expulsión no se hizo: la función sigue como estaba.
    pub const EXPULSION_CANCELADA: u32 = 13;
}

/// Operaciones de `AparatoRanura`.
pub mod operacion_ranura {
    pub const ENUMERAR: u32 = 0;
    /// Le da energía, espera el enlace y suma al registro lo que tenga.
    pub const ENCENDER: u32 = 1;
    /// Quita del uso lo que tiene y le corta la energía (si la controla).
    pub const APAGAR: u32 = 2;
    /// Como `APAGAR`, y además suelta el interbloqueo o ejecuta `_EJ0`.
    pub const EXPULSAR: u32 = 3;
    /// Enciende o apaga su indicador de atención, para ubicarla.
    pub const SENALAR: u32 = 4;
    pub const NO_SENALAR: u32 = 5;
}

/// Opción de `AparatoRanura`: quitar aunque los dueños no suelten.
pub const RANURA_FORZAR: u64 = 1 << 0;

/// Clase de una ranura (`InfoRanura::clase`).
pub mod clase_ranura {
    /// PCIe con el control concedido por el firmware.
    pub const NATIVA: u32 = 1;
    /// La maneja el firmware con métodos de ACPI (`_EJ0`).
    pub const ACPI: u32 = 2;
    /// PCIe sin control concedido: solo se observa.
    pub const OBSERVADA: u32 = 3;
}

/// Lo que tiene una ranura (`InfoRanura::capacidades`).
pub mod capacidad_ranura {
    pub const BOTON: u32 = 1 << 0;
    pub const CONTROL_ENERGIA: u32 = 1 << 1;
    /// Sensor del seguro de retención (MRL).
    pub const SENSOR_SEGURO: u32 = 1 << 2;
    pub const INDICADOR_ATENCION: u32 = 1 << 3;
    pub const INDICADOR_ENERGIA: u32 = 1 << 4;
    /// Admite que se saque la tarjeta sin avisar.
    pub const SORPRESA: u32 = 1 << 5;
    pub const INTERBLOQUEO: u32 = 1 << 6;
    /// Contención de errores en el puerto (DPC) encendida.
    pub const CONTENCION: u32 = 1 << 7;
}

/// Cómo está una ranura (`InfoRanura::estado`; los bits 0 y 1, como el detalle
/// de `evento_aparato::RANURA`).
pub mod estado_ranura {
    pub const TARJETA: u32 = 1 << 0;
    pub const ENLACE: u32 = 1 << 1;
    /// Falla de energía: no se enciende sola hasta cambiar la tarjeta.
    pub const FALLA: u32 = 1 << 2;
    pub const ENCENDIDA: u32 = 1 << 3;
    pub const SEGURO_ABIERTO: u32 = 1 << 4;
    pub const INTERBLOQUEADA: u32 = 1 << 5;
    /// Hay una expulsión en curso.
    pub const EXPULSANDO: u32 = 1 << 6;
    /// Se expulsó o se apagó por pedido: no se vuelve a usar sin `ENCENDER` o
    /// sin cambiar la tarjeta.
    pub const RETENIDA: u32 = 1 << 7;
}

/// Una ranura (`AparatoRanura`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoRanura {
    /// La del puerto PCIe o, si es de ACPI, la del aparato que va en ella.
    pub direccion: u32,
    /// Número físico (el del gabinete), 0 si no se sabe.
    pub numero: u32,
    /// `clase_ranura::*`.
    pub clase: u32,
    /// `capacidad_ranura::*`.
    pub capacidades: u32,
    /// `estado_ranura::*`.
    pub estado: u32,
    /// Funciones del registro que cuelgan de ella.
    pub funciones: u32,
}

/// Un BAR redimensionable (`AparatoBarTamano`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoBarRedimensionable {
    pub direccion: u32,
    pub bar: u32,
    /// Bytes que ocupa ahora y dónde está (0 = sin asignar).
    pub tamano: u64,
    pub fisica: u64,
    /// Bit n encendido: admite 2^(20 + n) bytes.
    pub admitidos: u64,
}

/// `cantidad` de `AparatoVirtuales` para leer sin cambiar nada.
pub const CONSULTAR_VIRTUALES: u64 = u64::MAX;

/// Funciones virtuales de una función física (`AparatoVirtuales`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoFuncionesVirtuales {
    pub direccion: u32,
    /// Las que admite y las que hay.
    pub total: u16,
    pub activas: u16,
    /// Identificador de aparato con el que aparecen.
    pub aparato: u16,
    /// Distancia de la física a la primera, y entre una y otra.
    pub desplazamiento: u16,
    pub paso: u16,
    pub _relleno: u16,
}

const _: () = {
    assert!(core::mem::size_of::<InfoRanura>() == 24);
    assert!(core::mem::size_of::<InfoBarRedimensionable>() == 32);
    assert!(core::mem::size_of::<InfoFuncionesVirtuales>() == 16);
};

/// Paquete de un puerto.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Paquete {
    pub clave: u64,
    pub tipo: u32,
    pub estado: i32,
    pub datos: [u64; 4],
}

/// Manija que viaja en un mensaje de canal.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ManijaEnMensaje {
    pub manija: Manija,
    /// Al escribir: `MANIJA_MOVER` o `MANIJA_DUPLICAR`. Al leer: 0.
    pub operacion: u32,
    /// Al escribir: derechos con los que llega (`derechos::MISMOS` = los mismos;
    /// nunca más de los que tiene). Al leer: derechos recibidos.
    pub derechos: u32,
    /// Al escribir: tipo esperado (`TipoObjeto` como u32, 0 = cualquiera; si no
    /// coincide, la escritura falla con `TipoIncorrecto`). Al leer: tipo recibido.
    pub tipo: u32,
}
/// La manija sale del proceso emisor.
pub const MANIJA_MOVER: u32 = 0;
/// El emisor conserva su manija y viaja una copia (requiere `DUPLICAR`).
pub const MANIJA_DUPLICAR: u32 = 1;

/// Argumentos de `CanalLlamar`. Los primeros 4 bytes de cada mensaje son el
/// identificador de transacción, que el núcleo pone al enviar.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct LlamadaCanal {
    /// Punteros: bytes y `ManijaEnMensaje` de envío y de recibo.
    pub bytes_envio: u64,
    pub manijas_envio: u64,
    pub bytes_recibo: u64,
    pub manijas_recibo: u64,
    pub largo_envio: u32,
    pub cantidad_manijas_envio: u32,
    pub capacidad_recibo: u32,
    pub capacidad_manijas_recibo: u32,
}

/// Máximo de bytes por mensaje de canal.
pub const MAX_BYTES_MENSAJE: usize = 64 * 1024;
/// Máximo de manijas por mensaje de canal.
pub const MAX_MANIJAS_MENSAJE: usize = 128;

/// Información de una manija (`ManijaInfo`).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct InfoManija {
    pub tipo: TipoObjeto,
    pub derechos: u32,
    /// Identificador único del objeto en todo el sistema (nunca se repite).
    pub id: u64,
    /// Identificador del objeto relacionado (otro extremo, proceso del hilo…), 0 si no hay.
    pub id_relacionado: u64,
}

/// Propiedades de objeto (`ObjetoLeerPropiedad` / `ObjetoEscribirPropiedad`).
pub mod propiedad {
    /// Nombre (texto UTF-8, hasta 32 bytes).
    pub const NOMBRE: u32 = 1;
    /// Código de salida de un proceso terminado (i64).
    pub const CODIGO_SALIDA: u32 = 2;
    /// Base de FS de un hilo (u64).
    pub const BASE_FS: u32 = 3;
    /// Base de GS de un hilo (u64).
    pub const BASE_GS: u32 = 4;
    /// Identificador de proceso o hilo (u64).
    pub const ID: u32 = 5;
}

/// Información de un proceso.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoProceso {
    pub id: u64,
    pub terminado: u32,
    pub hilos: u32,
    pub codigo_salida: i64,
    /// Bytes residentes de sus regiones. Una zona anfitriona compartida cuenta
    /// solo en el proceso que la creó.
    pub memoria_residente: u64,
    pub tiempo_usuario_ns: u64,
    pub tiempo_nucleo_ns: u64,
    pub fallos_pagina: u64,
}

/// Información de un hilo.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoHilo {
    pub id: u64,
    pub estado: u32,
    pub cpu: u32,
    /// Tiempo en modo usuario, sin contar el del huésped.
    pub tiempo_usuario_ns: u64,
    /// Tiempo corriendo código en modo huésped.
    pub tiempo_huesped_ns: u64,
    pub tiempo_nucleo_ns: u64,
    pub cambios_contexto: u64,
    pub clase: u32,
    pub valor_prioridad: i32,
}

/// Estados de hilo (`InfoHilo::estado`).
pub mod estado_hilo {
    pub const NUEVO: u32 = 0;
    pub const LISTO: u32 = 1;
    pub const CORRIENDO: u32 = 2;
    pub const BLOQUEADO: u32 = 3;
    pub const SUSPENDIDO: u32 = 4;
    pub const EN_EXCEPCION: u32 = 5;
    pub const TERMINADO: u32 = 6;
}

/// Información de un grupo.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoGrupo {
    pub id: u64,
    pub procesos: u32,
    pub hilos: u32,
    pub memoria: u64,
    pub memoria_maxima: u64,
    pub tiempo_cpu_ns: u64,
    pub limitaciones_cpu: u64,
}

/// Información de una región de un espacio (`EspacioConsultar`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoRegion {
    pub inicio: u64,
    pub largo: u64,
    pub permisos: u32,
    pub opciones: u32,
    pub id_memoria: u64,
    pub desplazamiento: u64,
    pub residente: u64,
}

/// Mensaje del canal de excepciones de un proceso. Viaja con dos manijas:
/// la del hilo y la de la excepción. El hilo sigue detenido hasta que se cierra
/// la manija de la excepción; la propiedad `RESUELTA` de la excepción decide si
/// el hilo continúa (con su estado, quizá modificado) o si la excepción pasa al
/// siguiente manejador.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MensajeExcepcion {
    pub id_proceso: u64,
    pub id_hilo: u64,
    pub vector: u32,
    pub _relleno: u32,
    pub codigo_error: u64,
    pub direccion: u64,
    pub registros: RegistrosGenerales,
}
/// Propiedad de una manija de excepción, de 8 bytes como toda propiedad
/// numérica: 1 = resuelta, el hilo continúa; 0 = no resuelta.
pub const PROPIEDAD_EXCEPCION_RESUELTA: u32 = 100;
/// Propiedad de una manija de excepción (solo lectura, 8 bytes): 1 = primera
/// oportunidad (la ve el depurador antes que nadie), 2 = segunda.
pub const PROPIEDAD_EXCEPCION_OPORTUNIDAD: u32 = 101;
/// Opción de `ProcesoCanalExcepciones`.
pub const EXCEPCIONES_DEPURADOR: u32 = 1 << 0;

/// Información de un aparato PCI.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoAparato {
    /// segmento << 16 | bus << 8 | dispositivo << 3 | función.
    pub direccion: u32,
    pub fabricante: u16,
    pub aparato: u16,
    pub clase: u8,
    pub subclase: u8,
    pub interfaz: u8,
    pub revision: u8,
    pub subsistema_fabricante: u16,
    pub subsistema: u16,
    pub bars: [InfoBar; 6],
    /// Vectores MSI y MSI-X que admite (0 si no tiene esa capacidad).
    pub vectores_msi: u16,
    pub vectores_msix: u16,
    /// 1 si ya fue entregado a un proceso.
    pub entregado: u8,
    /// Línea INTx (1..=4, 0 si no usa).
    pub pin_interrupcion: u8,
    /// 1 si dejó de responder (se quitó de su ranura o perdió el enlace).
    pub retirado: u8,
    pub _relleno: u8,
    /// Identificador de la IOMMU que lo traduce (0 si ninguna).
    pub iommu: u32,
    /// Grupo de aislamiento: los aparatos de un mismo grupo pueden hacer DMA
    /// entre sí sin pasar por la IOMMU, así que el núcleo solo los entrega
    /// todos al mismo proceso.
    pub grupo: u32,
    /// Dirección del puente del que cuelga (mismo formato que `direccion`), o
    /// `SIN_PADRE` si cuelga de un puente del anfitrión (bus raíz).
    pub padre: u32,
}

/// `InfoAparato::padre` de una función del bus raíz.
pub const SIN_PADRE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoBar {
    pub direccion: u64,
    pub tamano: u64,
    /// 0 = no existe, 1 = memoria de 32 bits, 2 = memoria de 64 bits, 3 = puertos E/S.
    pub tipo: u8,
    pub precargable: u8,
    pub _relleno: [u8; 6],
}

/// Interrupción de la plataforma (`InterrupcionPlataforma`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PlataformaInterrupcion {
    /// 0 = línea global del IOAPIC (GSI), 1 = evento de propósito general de ACPI (GPE).
    pub tipo: u32,
    pub numero: u32,
    /// 0 = por defecto del firmware; 1 = flanco; 2 = nivel.
    pub disparo: u8,
    /// 0 = por defecto; 1 = alto; 2 = bajo.
    pub polaridad: u8,
    pub _relleno: [u8; 6],
}

/// Información de la pantalla del firmware.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoPantalla {
    pub ancho: u32,
    pub alto: u32,
    pub pixeles_por_linea: u32,
    /// 0 = RGB, 1 = BGR, 2 = máscaras.
    pub formato: u32,
    pub mascaras: [u32; 4],
    pub tamano: u64,
}

/// Valor de ACPI (`AcpiEvaluar`), serializado: tipo (u32) y después el dato.
pub mod valor_acpi {
    pub const NINGUNO: u32 = 0;
    pub const ENTERO: u32 = 1;
    pub const CADENA: u32 = 2;
    pub const BUFER: u32 = 3;
    pub const PAQUETE: u32 = 4;
    pub const REFERENCIA: u32 = 5;
}

/// Petición de suspensión.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Suspension {
    /// Estado de reposo de ACPI (3 = S3), o `aparatos_acpi::suspension::*`
    /// (0 = reposo activo, 0xFF = el que prefiere la máquina).
    pub estado: u32,
    /// Segundos hasta despertar por la alarma del reloj (0 = solo por evento).
    pub despertar_segundos: u32,
}

/// Política de frecuencia del procesador.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PoliticaFrecuencia {
    /// 0 = según la carga, 1 = máximo rendimiento, 2 = ahorro, 3 = fija.
    pub modo: u32,
    /// Para `fija`: rendimiento 0..=255 (escala CPPC) o índice de estado P.
    pub valor: u32,
    /// Preferencia rendimiento/energía 0 (rendimiento)..=255 (energía).
    pub preferencia: u32,
    pub _relleno: u32,
}

/// Información de energía.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoEnergia {
    /// Estados de reposo de ACPI disponibles (bit n = Sn).
    pub estados_reposo: u32,
    /// 1 si el control de frecuencia es CPPC, 2 si son estados P, 0 ninguno.
    pub control_frecuencia: u32,
    pub frecuencia_minima_mhz: u32,
    pub frecuencia_nominal_mhz: u32,
    pub frecuencia_maxima_mhz: u32,
    pub estados_c: u32,
    pub politica: PoliticaFrecuencia,
}

/// Operaciones de `EnergiaMediciones`.
pub mod operacion_energia {
    pub const LEER: u64 = 0;
    pub const LIMITAR: u64 = 1;
    pub const RESIDENCIAS: u64 = 2;
}

/// Partes del procesador cuya energía se mide por separado (índices de
/// `MedicionEnergia::energia_uj`).
pub mod dominio_energia {
    pub const PAQUETE: usize = 0;
    pub const NUCLEOS: usize = 1;
    pub const GRAFICOS: usize = 2;
    pub const MEMORIA: usize = 3;
    /// Toda la máquina, donde el procesador lo sabe.
    pub const PLATAFORMA: usize = 4;
    pub const CANTIDAD: usize = 5;
}

/// Límite de potencia de un paquete.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct LimitePotencia {
    /// 0 = el sostenido, 1 = el de ráfaga.
    pub cual: u32,
    pub activo: u32,
    pub milivatios: u32,
    /// Tiempo sobre el que se promedia, en µs (0 al fijarlo: dejar el que está).
    pub ventana_us: u32,
}

/// Lo que consume y cómo está un paquete, y a qué frecuencia va una de sus CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MedicionEnergia {
    /// Energía de cada `dominio_energia` en µJ, desde la primera vez que alguien la
    /// pidió. La potencia es la diferencia entre dos lecturas.
    pub energia_uj: [u64; dominio_energia::CANTIDAD],
    /// Bit n: el dominio n existe en este procesador.
    pub dominios: u32,
    /// 1 si los límites se pueden cambiar; 0 si el procesador no los tiene o el
    /// firmware los cerró.
    pub limites_modificables: u32,
    pub limites: [LimitePotencia; 2],
    /// Potencia de diseño del paquete (0 si no se sabe).
    pub potencia_diseno_mw: u32,
    /// Frecuencia real de la CPU en el último segundo.
    pub frecuencia_mhz: u32,
    /// Temperatura en milésimas de °C (`i32::MIN` si no se sabe).
    pub temperatura_mc: i32,
    /// La de esa CPU, donde cada núcleo tiene su sensor (`i32::MIN` si no).
    pub nucleo_mc: i32,
    /// Veces que la CPU se frenó por calor desde el arranque.
    pub frenadas: u64,
}

/// Tiempo que el propio procesador contó en un estado de reposo.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ResidenciaEnergia {
    /// Nombre en ASCII, terminado en 0 o lleno.
    pub nombre: [u8; 16],
    pub ns: u64,
}

/// Residencias de una CPU y su paquete (`operacion_energia::RESIDENCIAS`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ResidenciasEnergia {
    pub cantidad: u64,
    pub estados: [ResidenciaEnergia; 16],
}

/// Modos de `MemoriaPolitica`.
pub mod politica_nodos {
    /// Del nodo más cercano a quien la pide (lo que se hace si nadie elige).
    pub const CERCANA: u64 = 0;
    /// De esos nodos, y de otros si se acaban.
    pub const PREFERIR: u64 = 1;
    /// Solo de esos nodos: `SinMemoria` si se acaban.
    pub const ATAR: u64 = 2;
    /// Repartida página a página entre esos nodos.
    pub const INTERCALAR: u64 = 3;
}

/// Eventos de energía (bits de `EnergiaEventos`).
pub mod evento_energia {
    pub const BOTON_ENCENDIDO: u32 = 1 << 0;
    pub const BOTON_REPOSO: u32 = 1 << 1;
    pub const ALARMA_RELOJ: u32 = 1 << 2;
    pub const REANUDADO: u32 = 1 << 3;
    pub const TAPA: u32 = 1 << 4;
    /// El sistema va a suspender: el programa se prepara y da su conformidad con
    /// su siguiente `EnergiaEventos`. Si alguno no responde en 5 s, la suspensión
    /// se cancela (`PlazoVencido`) y llega `REANUDADO`.
    pub const SUSPENDIENDO: u32 = 1 << 5;
    /// El anfitrión de esta máquina virtual pide apagarla.
    pub const APAGADO_PEDIDO: u32 = 1 << 6;
    /// El anfitrión de esta máquina virtual pide reiniciarla.
    pub const REINICIO_PEDIDO: u32 = 1 << 7;
}

/// Operaciones de `Anfitrion` (`a`, `b`, `c` son sus argumentos).
pub mod operacion_anfitrion {
    /// Avisa a quien decide la energía que el anfitrión pide apagar (`a` = 0) o
    /// reiniciar (`a` = 1): eventos `APAGADO_PEDIDO` y `REINICIO_PEDIDO`.
    pub const PEDIR_APAGADO: u64 = 0;
    /// Pone la hora de pared en `a` (ns desde 1970) si la actual se aparta más de
    /// `b` ns (0: siempre). Devuelve 1 si la cambió.
    pub const HORA: u64 = 1;
    /// La memoria del huésped, en bytes: `a` = 0 la total, 1 la libre. Para quien
    /// la presta al anfitrión y tiene que dejar un margen.
    pub const MEMORIA: u64 = 2;
    /// Hyper-V: `HvCallPostMessage` o `HvCallSignalEvent`. `a` = código, `b` =
    /// puntero a la entrada, `c` = bytes (hasta 256). Devuelve el estado.
    pub const HYPERV_LLAMAR: u64 = 0x100;
    /// Hyper-V: fin de mensaje del SynIC de la CPU 0 (`HV_X64_MSR_EOM`).
    pub const HYPERV_FIN_MENSAJE: u64 = 0x101;
    /// Xen: `EVTCHNOP_send` al puerto `a`.
    pub const XEN_NOTIFICAR: u64 = 0x200;
    /// Xen: cierra el puerto `a` que este proceso abrió.
    pub const XEN_CERRAR: u64 = 0x201;
    /// Xen: le entrega las páginas de la memoria anónima `a` (hasta 256), que
    /// quedan fijadas. Devuelve con qué número pedirlas de vuelta.
    pub const XEN_PRESTAR: u64 = 0x202;
    /// Xen: pide de vuelta el bloque prestado `a`.
    pub const XEN_RECUPERAR: u64 = 0x203;
    /// VMware: la puerta trasera. `a` = puntero a `[u32; 6]` (EAX, EBX, ECX, EDX,
    /// ESI, EDI), que entran y salen. Solo las órdenes que usan sus servicios.
    pub const VMWARE_PUERTA: u64 = 0x300;
}

/// Operaciones de `AnfitrionObjetos`.
pub mod objetos_anfitrion {
    /// [dominio DMA directo]: la dirección de bus es la física del huésped. Para
    /// lo que el anfitrión lee por dirección física y no pasa por una IOMMU.
    pub const DOMINIO: u64 = 0;
    /// Hyper-V: identifica al huésped, activa la página de hiperllamadas y el
    /// SynIC en la CPU 0. [interrupción del SINT2, página de mensajes, página de
    /// sucesos]; devuelve el índice de procesador virtual de la CPU 0. Se repite
    /// al despertar.
    pub const HYPERV: u64 = 0x100;
    /// Xen: página de hiperllamadas, `shared_info` y vector de sucesos. Sin
    /// manijas. Se repite al despertar.
    pub const XEN: u64 = 0x200;
    /// Xen: abre un puerto de sucesos sin conectar para el dominio `a`.
    /// [interrupción]; devuelve el puerto.
    pub const XEN_PUERTO: u64 = 0x201;
    /// Xen: el anillo de XenStore. [memoria, interrupción]; devuelve su puerto.
    pub const XEN_ALMACEN: u64 = 0x202;
    /// Xen: `a` marcos de la tabla de permisos (versión 1). [memoria]; devuelve
    /// los marcos.
    pub const XEN_TABLA: u64 = 0x203;
}

/// Políticas de ahorro de energía de los enlaces PCIe (`EnergiaAspm`).
pub mod politica_aspm {
    /// Lo que dejó el firmware, tal cual (lo que se hace si el usuario no elige).
    pub const FIRMWARE: u32 = 0;
    /// Sin ahorro: L0s, L1 y sus subestados apagados en todos los enlaces.
    pub const RENDIMIENTO: u32 = 1;
    /// L0s y L1 donde los dos extremos los admiten y la latencia de salida
    /// cabe en lo aceptable de cada punto final de abajo; sin subestados.
    pub const AHORRO: u32 = 2;
    /// Lo de `AHORRO` más los subestados L1.1 y L1.2 de ASPM donde los dos
    /// extremos los admiten (L1.2 solo con LTR encendido en los dos).
    pub const AHORRO_MAXIMO: u32 = 3;
    /// No cambia nada: solo lee.
    pub const CONSULTAR: u32 = u32::MAX;
}

/// Estados de ahorro de un enlace PCIe (bits de `EnlaceAspm`).
pub mod estado_aspm {
    pub const L0S: u32 = 1 << 0;
    pub const L1: u32 = 1 << 1;
    /// Subestado L1.1 de ASPM.
    pub const L1_1: u32 = 1 << 2;
    /// Subestado L1.2 de ASPM.
    pub const L1_2: u32 = 1 << 3;
}

/// Por qué un estado que los dos extremos admiten no se permite (bits de
/// `EnlaceAspm::motivos`).
pub mod motivo_aspm {
    /// La salida de L0s pasa de lo aceptable de algún punto final de abajo.
    pub const LATENCIA_L0S: u32 = 1 << 0;
    /// La salida de L1 (más 1 µs por conmutador) pasa de lo aceptable.
    pub const LATENCIA_L1: u32 = 1 << 1;
    /// L1.2 pide LTR encendido en los dos extremos.
    pub const SIN_LTR: u32 = 1 << 2;
    /// Algún extremo es anterior a PCIe 1.1 (sin informe de errores por
    /// papel): no se le cambia nada.
    pub const ANTERIOR_A_1_1: u32 = 1 << 3;
    /// Un extremo no tiene la capacidad PCIe o no se pudo leer.
    pub const SIN_CAPACIDAD: u32 = 1 << 4;
}

/// Un enlace PCIe: el puerto de abajo de un puente (raíz o conmutador) y el
/// componente que cuelga de él.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EnlaceAspm {
    /// Dirección empacada (como `InfoAparato::direccion`) del puerto de arriba del enlace.
    pub puerto: u32,
    /// Dirección empacada de la función 0 del componente de abajo.
    pub aparato: u32,
    /// Funciones del componente de abajo.
    pub funciones: u32,
    /// `estado_aspm` que admiten los dos extremos.
    pub admitidos: u32,
    /// `estado_aspm` que además pasan las comprobaciones (latencias, LTR).
    pub permitidos: u32,
    /// `estado_aspm` que había dejado el firmware.
    pub firmware: u32,
    /// `estado_aspm` encendidos ahora, leídos del hardware (el puerto y todas
    /// las funciones de abajo; si no coinciden, solo los que tienen todos).
    pub activos: u32,
    /// `motivo_aspm` de lo admitido que no se permite.
    pub motivos: u32,
    /// Salida de L0s: la mayor de los dos extremos, en ns.
    pub salida_l0s_ns: u32,
    /// Salida de L1: la mayor de los dos extremos más 1 µs por cada
    /// conmutador entre el enlace y el punto final más exigente, en ns.
    pub salida_l1_ns: u32,
    /// Lo aceptable de los puntos finales de abajo (el menor), en ns;
    /// `u32::MAX` si ninguno pone límite.
    pub aceptable_l0s_ns: u32,
    pub aceptable_l1_ns: u32,
}

/// Lo que pide `HibernacionPreparar`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PeticionHibernacion {
    /// Bytes de la partición de hibernación de Nuvarok que encontró quien
    /// escribe (`comun::hibernacion::GUID_PARTICION`); 0 si no hay.
    pub capacidad: u64,
    /// Dirección de un arreglo de `cantidad_procesos` manijas de procesos
    /// (`LEER`) que no se congelan: los manejadores que necesita quien escribe.
    pub procesos: u64,
    pub cantidad_procesos: u32,
    pub _relleno: u32,
}

/// Procesos que puede nombrar `PeticionHibernacion` (sin contar al que llama).
pub const MAX_PROCESOS_HIBERNACION: usize = 32;

/// Lo que devuelve `HibernacionPreparar`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoHibernacion {
    /// `estado_hibernacion`.
    pub estado: u32,
    pub procesos_congelados: u32,
    pub hilos_congelados: u32,
    pub _relleno: u32,
    /// Bytes de la imagen (todo lo que hay que escribir).
    pub bytes_totales: u64,
    pub paginas_datos: u64,
    pub paginas_indice: u64,
    /// `Encabezado::identificador`.
    pub identificador: u64,
    /// Tiempo con las CPU detenidas para la instantánea, en ns.
    pub detenido_ns: u64,
}

/// Estados de `InfoHibernacion::estado`.
pub mod estado_hibernacion {
    /// La instantánea está tomada y lista para leerse y escribirse.
    pub const TOMADA: u32 = 1;
    /// Esta llamada vuelve en el sistema restaurado desde la imagen: no se
    /// escribe nada; todo ya está descongelado.
    pub const RESTAURADA: u32 = 2;
}

/// Modos de `HibernacionTerminar`.
pub mod modo_hibernacion {
    /// Libera la imagen y descongela todo.
    pub const CANCELAR: u32 = 0;
    /// Entra a S4 (`\_S4`); sin S4, apaga (S5).
    pub const ENTRAR: u32 = 1;
    /// Apaga (S5).
    pub const APAGAR: u32 = 2;
}

/// Mediciones de una CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MedicionesCpu {
    pub cpu: u32,
    pub apic: u32,
    pub frecuencia_mhz: u32,
    pub estado_c: u32,
    pub tiempo_usuario_ns: u64,
    pub tiempo_nucleo_ns: u64,
    pub tiempo_inactivo_ns: u64,
    pub tiempo_interrupciones_ns: u64,
    pub cambios_contexto: u64,
    pub interrupciones: u64,
    pub llamadas: u64,
    pub fallos_pagina: u64,
    pub ipis: u64,
    pub vaciados_tlb: u64,
    pub hilos_listos: u32,
    pub _relleno: u32,
    /// Latencia de despertar a correr: percentiles 50, 90, 99 y máximo, en ns.
    pub latencia_ns: [u64; 4],
}

/// Mediciones del sistema.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MedicionesSistema {
    pub tiempo_encendido_ns: u64,
    pub cpus: u32,
    pub procesos: u32,
    pub hilos: u32,
    pub _relleno: u32,
    pub memoria_total: u64,
    pub memoria_libre: u64,
    pub memoria_nucleo: u64,
    pub memoria_paginas_tablas: u64,
    pub memoria_recuperable: u64,
    pub arranque_cargador_ns: u64,
    pub arranque_nucleo_ns: u64,
}

/// Modo del depurador del núcleo (opción `depurador`).
pub mod modo_depurador {
    /// Sin depurador: el arranque y las excepciones del núcleo son los de siempre.
    pub const APAGADO: u32 = 0;
    /// Monitor mínimo por el puerto serie y la pantalla (o por el transporte
    /// de modo usuario, `DepuracionConectar`).
    pub const MONITOR: u32 = 1;
    /// Depurador remoto (protocolo de gdb) por el puerto serie (o por el
    /// transporte de modo usuario).
    pub const GDB: u32 = 2;
    /// Bit de `DepuracionConectar`: el transporte sale por la red. Solo se
    /// acepta con la opción de arranque `depuracion_red=<clave>`, y entrega
    /// la clave con la que se autentica cada datagrama.
    pub const RED: u32 = 1 << 8;
}

/// Largo mínimo de la clave de la opción de arranque `depuracion_red`.
pub const MIN_CLAVE_DEPURACION_RED: usize = 16;
/// Largo máximo de la clave de la opción de arranque `depuracion_red` (y
/// capacidad que pide `DepuracionConectar` con `modo_depurador::RED`).
pub const MAX_CLAVE_DEPURACION_RED: usize = 64;

/// Protecciones de la base que `AnclaLevantar` quita a un proceso.
pub mod proteccion_base {
    /// Mapeos con escritura y ejecución a la vez (W^X).
    pub const W_X: u32 = 1 << 0;
    /// `MemoriaFisica` sobre la memoria que administra el núcleo, la suya incluida.
    pub const MEMORIA: u32 = 1 << 1;
    /// `PuertosEs` sobre los puertos que usa el núcleo.
    pub const PUERTOS: u32 = 1 << 2;
    /// `AparatoConfigEscribir` sobre los bits que el núcleo conserva para sí.
    pub const CONFIGURACION: u32 = 1 << 3;
    /// `MsrLeer` y `MsrEscribir`.
    pub const REGISTROS: u32 = 1 << 4;
    pub const TODAS: u32 = (1 << 5) - 1;
}

/// Resultado de `DepuradorProbar`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PruebaDepurador {
    /// `modo_depurador` según las opciones del núcleo.
    pub modo: u32,
    /// 1 si hay puerto serie COM1.
    pub serie: u32,
    /// Veces que se llamó a la función de prueba con cada punto puesto.
    pub llamadas: u32,
    /// Disparos del punto de software (`int3`) puesto al inicio de la función.
    pub disparos_software: u32,
    /// Disparos del punto de hardware de ejecución sobre la función.
    pub disparos_ejecucion: u32,
    /// Escrituras hechas sobre el dato vigilado.
    pub escrituras: u32,
    /// Disparos del punto de hardware de escritura sobre el dato.
    pub disparos_escritura: u32,
    /// Pasos atrapados con TF sobre la secuencia de prueba.
    pub pasos: u32,
    /// Pasos que debe atrapar la secuencia de prueba.
    pub pasos_esperados: u32,
    /// Ranura de DR0..DR3 usada para los puntos de hardware (`u32::MAX`: no había libre).
    pub ranura: u32,
    /// Suma de los resultados de la función con los puntos puestos.
    pub resultado_con_puntos: u64,
    /// La misma suma calculada sin puntos.
    pub resultado_esperado: u64,
    /// 1 si, al quitar el punto de software, el byte original quedó en su lugar.
    pub restaurado: u32,
    pub _relleno: u32,
}

/// Eventos por su nombre para `ConfigContadores::eventos`: `MARCA | número`, con
/// `USR` (bit 16) y `OS` (bit 17) como en los demás. El núcleo pone el código de
/// cada procesador; `NoSoportado` si el de esta máquina no lo cuenta.
pub mod evento_generico {
    pub const MARCA: u64 = 1 << 63;
    /// No cuenta nada.
    pub const NINGUNO: usize = 0;
    pub const CICLOS: usize = 1;
    pub const INSTRUCCIONES: usize = 2;
    pub const REFERENCIAS_CACHE: usize = 3;
    pub const FALLOS_CACHE: usize = 4;
    pub const SALTOS: usize = 5;
    pub const SALTOS_FALLADOS: usize = 6;
    /// Ciclos a la frecuencia nominal, sin dormir.
    pub const CICLOS_REFERENCIA: usize = 7;
    /// Ciclos sin nada que ejecutar, y sin lugar donde ejecutarlo.
    pub const ESPERA_FRENTE: usize = 8;
    pub const ESPERA_FONDO: usize = 9;
    /// Ranuras de emisión: todas, y las cuatro partes en que se dividen.
    pub const RANURAS: usize = 10;
    pub const RANURAS_RETIRADAS: usize = 11;
    pub const RANURAS_MAL_ADIVINADAS: usize = 12;
    pub const RANURAS_ESPERA_FRENTE: usize = 13;
    pub const RANURAS_ESPERA_FONDO: usize = 14;
    pub const CANTIDAD: usize = 15;
}

/// Configuración de contadores de rendimiento (PMU).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ConfigContadores {
    /// Manija de hilo a medir (0 = toda la CPU indicada).
    pub hilo: Manija,
    pub cpu: u32,
    pub cantidad: u32,
    pub _relleno: u32,
    /// Selector de evento de cada contador (el registro de
    /// control del procesador sin los bits de habilitación, o un `evento_generico`).
    pub eventos: [u64; 6],
}

/// Salida de un invitado (`ProcesadorVirtualCorrer`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SalidaInvitado {
    /// Código de salida de SVM.
    pub codigo: u64,
    pub info1: u64,
    pub info2: u64,
    pub rip_siguiente: u64,
    pub direccion_fisica: u64,
}

/// Mensaje inicial que recibe el primer programa (`inicio`) por el canal que
/// le pasa el núcleo en `rdi`. Lo sigue una lista de `ManijaInicial`; las
/// manijas viajan en el mismo mensaje en ese orden.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MensajeInicial {
    pub version: u32,
    pub cantidad_manijas: u32,
    /// Dirección de la página de tiempo en el espacio del programa.
    pub pagina_tiempo: u64,
    /// Base donde quedó cargado el programa.
    pub base_programa: u64,
}

/// Papel de cada manija del mensaje inicial.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ManijaInicial {
    pub papel: u32,
    /// Para `PROGRAMA`: índice en el paquete de arranque.
    pub indice: u32,
    pub nombre: [u8; 48],
}

impl Default for ManijaInicial {
    fn default() -> Self {
        ManijaInicial { papel: 0, indice: 0, nombre: [0; 48] }
    }
}

pub mod papel {
    pub const PROCESO_PROPIO: u32 = 1;
    pub const HILO_PROPIO: u32 = 2;
    pub const ESPACIO_PROPIO: u32 = 3;
    pub const GRUPO_RAIZ: u32 = 4;
    pub const RECURSO_RAIZ: u32 = 5;
    /// Memoria de solo lectura con un archivo del paquete de arranque.
    pub const PROGRAMA: u32 = 6;
    /// Memoria con el registro persistente del arranque anterior.
    pub const REGISTRO_PREVIO: u32 = 7;
    /// Canal que quien arranca el programa le da para hablar con él o con un
    /// servicio; `nombre` dice para qué.
    pub const CANAL: u32 = 8;
    /// Recurso derivado (`indice` = `TipoRecurso`).
    pub const RECURSO: u32 = 9;
    /// Memoria de solo lectura con el ELF que carga el cargador dinámico
    /// (nombre = nombre del archivo).
    pub const EJECUTABLE: u32 = 10;
    /// Memoria de solo lectura con una biblioteca compartida que el cargador
    /// dinámico puede usar para cumplir un `DT_NEEDED` (nombre = nombre con
    /// que se la pide).
    pub const BIBLIOTECA: u32 = 11;
    /// Memoria de solo lectura con el volcado que dejó el núcleo al caer en
    /// la pantalla de fallos en el arranque anterior (formato en
    /// `comun::volcado`). Se entrega una sola vez.
    pub const VOLCADO_PREVIO: u32 = 12;
    /// Memoria de solo lectura con los datos del arranque (`DatosArranque`).
    pub const ARRANQUE: u32 = 13;
    /// Memoria de solo lectura con lo último que hizo cada CPU en un arranque anterior
    /// que no acabó apagando ni reiniciando (`comun::medicion::caja`).
    pub const CAJA_PREVIA: u32 = 14;
}

/// Lo que `inicio` necesita saber de cómo se arrancó (`papel::ARRANQUE`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DatosArranque {
    /// Combinación de `datos_arranque`.
    pub banderas: u32,
    pub _relleno: u32,
    /// GUID único (los 16 bytes de la tabla GPT) de la partición de la que se
    /// arrancó; en cero si el firmware no lo dijo.
    pub particion: [u8; 16],
}

impl DatosArranque {
    pub const BYTES: usize = 24;

    pub fn en_bytes(&self) -> [u8; Self::BYTES] {
        let mut b = [0u8; Self::BYTES];
        b[..4].copy_from_slice(&self.banderas.to_le_bytes());
        b[8..].copy_from_slice(&self.particion);
        b
    }

    pub fn desde_bytes(b: &[u8; Self::BYTES]) -> DatosArranque {
        let mut d = DatosArranque { banderas: u32::from_le_bytes([b[0], b[1], b[2], b[3]]), ..Default::default() };
        d.particion.copy_from_slice(&b[8..]);
        d
    }
}

pub mod datos_arranque {
    /// La opción de arranque `pruebas`: `inicio` corre todas sus pruebas.
    pub const PRUEBAS: u32 = 1;
    /// La opción de arranque `depuracion_red` está puesta.
    pub const DEPURACION_RED: u32 = 2;
    /// La opción de arranque `medir`: se miden desde el arranque y así se queda.
    pub const MEDIR: u32 = 4;
}

/// Resultado de `ProcesoCargar`: dónde quedó el programa en el espacio del
/// proceso. Para arrancarlo: `ProcesoIniciar(proceso, hilo, entrada,
/// tope_pila, canal, base)` según «Arranque de hilos y programas».
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProgramaCargado {
    /// Base de carga (la imagen empieza aquí).
    pub base: u64,
    /// Dirección absoluta del punto de entrada.
    pub entrada: u64,
    /// Bytes de la imagen en páginas enteras.
    pub tamano_imagen: u64,
    /// Primera dirección de la pila.
    pub pila: u64,
    /// Fin de la pila (exclusivo): lo que se pasa como pila a `ProcesoIniciar`.
    pub tope_pila: u64,
    /// Dirección de la página de tiempo en ese espacio.
    pub pagina_tiempo: u64,
}

/// Versión de `EntornoDinamico`.
pub const VERSION_ENTORNO_DINAMICO: u32 = 1;
/// Bytes en cero, desde el puntero de hilo hacia arriba, que el cargador
/// dinámico deja al hilo principal para el bloque propio del hilo (el
/// primer campo es el propio puntero de hilo, como pide la convención de
/// TLS de x86-64).
pub const RESERVA_BLOQUE_HILO: u64 = 512;

/// Entorno que el cargador dinámico entrega a un programa enlazado
/// dinámicamente. La entrada del programa recibe `rdi` = canal con el
/// `MensajeInicial`, `rsi` = base de carga del programa y `rdx` = dirección
/// de este entorno (un programa static-pie arrancado por el núcleo recibe
/// `rdx = 0`). La base de FS del hilo principal ya apunta a `tp_principal`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EntornoDinamico {
    pub version: u32,
    pub _relleno: u32,
    /// `extern "C" fn()`: corre los finalizadores de todos los módulos (una
    /// sola vez). El programa la llama antes de salir.
    pub finalizar: u64,
    /// Bytes bajo el puntero de hilo que ocupan los bloques de TLS estáticos
    /// de todos los módulos (múltiplo de `tls_alineacion`; 0 si no hay TLS).
    pub tls_tamano: u64,
    /// Alineación que pide el puntero de hilo (potencia de 2, al menos 64).
    pub tls_alineacion: u64,
    /// `extern "C" fn(tp: u64)`: llena los bloques de TLS bajo `tp` con sus
    /// imágenes iniciales y escribe `tp` en `[tp]`. La memoria de
    /// `[tp - tls_tamano, tp + RESERVA_BLOQUE_HILO)` debe estar en cero.
    pub tls_iniciar: u64,
    /// Puntero de hilo del hilo principal; deja `RESERVA_BLOQUE_HILO` bytes
    /// propios desde ahí.
    pub tp_principal: u64,
}

/// Página de tiempo: el núcleo la publica de solo lectura en cada proceso.
/// Para leerla: repetir mientras `secuencia` sea impar o cambie entre el
/// principio y el fin de la lectura.
#[repr(C)]
#[derive(Debug)]
pub struct PaginaTiempo {
    pub secuencia: u32,
    /// 1 si el TSC es invariante y está sincronizado entre CPUs (si es 0, usar `RelojMonotonico`).
    pub tsc_confiable: u32,
    /// ns = ((tsc - tsc_base) * multiplicador) >> desplazamiento + ns_base.
    pub tsc_base: u64,
    pub ns_base: u64,
    pub multiplicador: u64,
    pub desplazamiento: u32,
    /// Número de la grabación de mediciones en curso, 0 si está apagada. Se lee sin
    /// mirar la secuencia.
    pub medicion: u32,
    /// Hora de pared = monotónico + desplazamiento_pared_ns.
    pub desplazamiento_pared_ns: i64,
    pub frecuencia_tsc_hz: u64,
}

/// Convierte el valor de `rax` en un resultado.
pub const fn resultado(valor: i64) -> Result<u64, Error> {
    if valor >= 0 {
        Ok(valor as u64)
    } else {
        match Error::desde_codigo(valor) {
            Some(e) => Err(e),
            None => Err(Error::Interno),
        }
    }
}

/// Números y estructuras de la virtualización (`Maquina*`, `ProcesadorVirtual*`):
/// tipos de trampa, tipos de estado del procesador virtual, valores especiales
/// de `ProcesadorVirtualInterrumpir` y las estructuras de cada estado. Todas son
/// `repr(C)` formadas solo por enteros.
pub mod virtualizacion {
    /// Tipos de trampa de `MaquinaTrampa(maquina, tipo, direccion, largo, puerto, clave)`.
    ///
    /// Una trampa entrega como paquete al `puerto` (con `clave`) las escrituras
    /// del invitado en el rango, sin detener al procesador virtual: el núcleo
    /// decodifica la escritura, encola un paquete `paquete::TRAMPA_INVITADO` y
    /// sigue con la instrucción siguiente. Las lecturas, las instrucciones que el
    /// núcleo no sabe decodificar y las escrituras que no caben en el puerto salen
    /// como cualquier otro acceso: `ProcesadorVirtualCorrer` vuelve con la salida.
    /// Con `puerto = 0` se quitan las trampas de ese tipo contenidas en el rango.
    pub mod trampa {
        /// Memoria del invitado: `direccion` y `largo` en bytes, alineados a 4 KiB,
        /// en direcciones físicas del invitado que no estén mapeadas.
        pub const MMIO: u32 = 1;
        /// Puertos de E/S: `direccion` es el primer puerto y `largo` la cantidad.
        pub const PUERTOS: u32 = 2;
    }

    /// Datos de un paquete `paquete::TRAMPA_INVITADO`:
    /// - `datos[0]`: dirección física del invitado (MMIO) o número de puerto.
    /// - `datos[1]`: valor escrito (en los bytes bajos según el tamaño).
    /// - `datos[2]`: tamaño en bytes (1, 2, 4 u 8) en los bits 0..8 y el tipo de
    ///   trampa (`trampa::*`) en los bits 8..16.
    /// - `datos[3]`: identificador del procesador virtual que escribió.
    pub const DESPLAZAMIENTO_TIPO_PAQUETE: u32 = 8;

    /// Valores especiales de `ProcesadorVirtualInterrumpir(procesador, vector)`.
    /// Los vectores 16..=255 piden una interrupción externa con ese vector (los
    /// 0..16 son de excepciones y no se aceptan).
    pub mod interrupcion {
        /// Mayor vector de interrupción externa.
        pub const VECTOR_MAXIMO: u64 = 255;
        /// Interrupción no enmascarable.
        pub const NMI: u64 = 0x100;
        /// Saca al procesador virtual de la ejecución: el `ProcesadorVirtualCorrer`
        /// en curso (o el próximo) vuelve con `Error::Cancelado`.
        pub const EXPULSAR: u64 = 0x101;
    }

    /// Tipos de estado de `ProcesadorVirtualLeerEstado` y `ProcesadorVirtualEscribirEstado`.
    /// El largo tiene que ser exactamente el tamaño del estado (al leer, uno
    /// menor da `BuferChico` con el tamaño en `rdx`).
    pub mod estado {
        /// `RegistrosInvitado`.
        pub const GENERAL: u32 = 1;
        /// `SistemaInvitado`.
        pub const SISTEMA: u32 = 2;
        /// Área XSAVE en formato estándar, del tamaño del área vectorial del núcleo.
        pub const VECTORIAL: u32 = 3;
        /// `ControlInvitado`.
        pub const CONTROL: u32 = 4;
        /// Mapa de MSR de 8 KiB con el formato del MSRPM de SVM: dos bits por MSR
        /// (lectura, escritura); 1 = el acceso sale al usuario. Al leer se ve el
        /// mapa efectivo (lo pedido más lo que el núcleo intercepta siempre).
        pub const MSR: u32 = 5;
        /// `EventosInvitado`.
        pub const EVENTOS: u32 = 6;
        /// `DetalleSalida` de la última salida (solo lectura).
        pub const SALIDA: u32 = 7;
    }

    /// Tamaño del mapa de MSR (`estado::MSR`).
    pub const TAMANO_MAPA_MSR: usize = 8192;

    /// Instrucciones que salen al usuario según `ControlInvitado::instrucciones`.
    ///
    /// En Intel, `ProcesadorVirtualEscribirEstado(CONTROL)` da `NoSoportado` si se
    /// piden las lecturas de CR0, CR2 o CR4, las escrituras de CR2, `INTN`, o una
    /// sola de `LECTURA_TABLAS` y `ESCRITURA_TABLAS`: el procesador no las saca.
    pub mod control {
        pub const CPUID: u32 = 1 << 0;
        pub const HLT: u32 = 1 << 1;
        pub const RDTSC: u32 = 1 << 2;
        pub const RDTSCP: u32 = 1 << 3;
        /// Sale siempre, pedido o no: el núcleo no deja leer al invitado los
        /// contadores de rendimiento del anfitrión.
        pub const RDPMC: u32 = 1 << 4;
        pub const PAUSE: u32 = 1 << 5;
        pub const INVLPG: u32 = 1 << 6;
        /// `INT n`.
        pub const INTN: u32 = 1 << 7;
        /// Lecturas de IDTR, GDTR, LDTR y TR.
        pub const LECTURA_TABLAS: u32 = 1 << 8;
        /// Escrituras de IDTR, GDTR, LDTR y TR.
        pub const ESCRITURA_TABLAS: u32 = 1 << 9;
        /// Escrituras de CR0 que cambian algo más que TS o MP.
        pub const CR0_SELECTIVO: u32 = 1 << 10;
        /// Ventana de interrupción: `ProcesadorVirtualCorrer` vuelve con el
        /// código de salida `SALIDA_VENTANA` en cuanto el invitado puede
        /// recibir una interrupción (IF = 1 y fuera de la sombra). Es para el
        /// monitor que lleva su propio controlador de interrupciones e inyecta
        /// con `EventosInvitado::inyectar`; la sigue pidiendo mientras el bit
        /// esté puesto.
        pub const VENTANA: u32 = 1 << 11;
        pub const TODAS: u32 = (1 << 12) - 1;
        /// Lo que sale al usuario en un procesador virtual nuevo.
        pub const INICIAL: u32 = CPUID | HLT;
        /// Código de salida (el VINTR de SVM) de la ventana pedida con `VENTANA`.
        pub const SALIDA_VENTANA: u64 = 0x64;
    }

    /// Registros generales del invitado (`estado::GENERAL`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct RegistrosInvitado {
        pub rax: u64,
        pub rbx: u64,
        pub rcx: u64,
        pub rdx: u64,
        pub rsi: u64,
        pub rdi: u64,
        pub rbp: u64,
        pub rsp: u64,
        pub r8: u64,
        pub r9: u64,
        pub r10: u64,
        pub r11: u64,
        pub r12: u64,
        pub r13: u64,
        pub r14: u64,
        pub r15: u64,
        pub rip: u64,
        pub rflags: u64,
    }

    /// Registro de segmento del invitado con su parte oculta. `atributos` es el
    /// formato de 12 bits de la VMCB: bits 55:52 y 47:40 del descriptor.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct SegmentoInvitado {
        pub selector: u16,
        pub atributos: u16,
        pub limite: u32,
        pub base: u64,
    }

    /// Estado de sistema del invitado (`estado::SISTEMA`).
    ///
    /// `efer` se ve sin `SVME` (el núcleo lo pone en la VMCB, que lo exige).
    /// `dr7` no puede habilitar puntos de parada (bits 0..8): el invitado no usa
    /// los registros de depuración del hardware y todo acceso a DR0–DR7 sale al
    /// usuario. `xcr0`, `tsc_aux`, `spec_ctrl` y `pat` se validan al escribir.
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct SistemaInvitado {
        pub es: SegmentoInvitado,
        pub cs: SegmentoInvitado,
        pub ss: SegmentoInvitado,
        pub ds: SegmentoInvitado,
        pub fs: SegmentoInvitado,
        pub gs: SegmentoInvitado,
        pub gdtr: SegmentoInvitado,
        pub ldtr: SegmentoInvitado,
        pub idtr: SegmentoInvitado,
        pub tr: SegmentoInvitado,
        pub cr0: u64,
        pub cr2: u64,
        pub cr3: u64,
        pub cr4: u64,
        /// CR8 del invitado (V_TPR, 4 bits).
        pub cr8: u64,
        pub efer: u64,
        pub dr6: u64,
        pub dr7: u64,
        pub star: u64,
        pub lstar: u64,
        pub cstar: u64,
        pub sfmask: u64,
        pub kernel_gs_base: u64,
        pub sysenter_cs: u64,
        pub sysenter_esp: u64,
        pub sysenter_eip: u64,
        /// PAT del invitado (G_PAT).
        pub pat: u64,
        pub xcr0: u64,
        pub tsc_aux: u64,
        pub spec_ctrl: u64,
        /// Nivel de privilegio actual (0..=3).
        pub cpl: u32,
        pub _relleno: u32,
    }

    /// Qué sale al usuario (`estado::CONTROL`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ControlInvitado {
        /// Bit n: la excepción n sale al usuario. Los bits 2 y 9 no existen; la 18
        /// (#MC) la atiende siempre el núcleo. Sin su bit, #DB (1) y #AC (17) los
        /// intercepta igual el núcleo y los devuelve al invitado.
        pub excepciones: u32,
        /// `control::*`.
        pub instrucciones: u32,
        /// Bit n: las lecturas de CRn salen al usuario.
        pub lecturas_cr: u16,
        /// Bit n: las escrituras de CRn salen al usuario.
        pub escrituras_cr: u16,
        pub _relleno: u32,
        /// Se suma al TSC que lee el invitado.
        pub desplazamiento_tsc: u64,
    }

    /// Eventos del invitado (`estado::EVENTOS`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct EventosInvitado {
        /// Evento que se inyecta en la próxima entrada, con el formato de EVENTINJ
        /// (0 = ninguno). Tras una salida que interrumpió la entrega de un evento,
        /// el núcleo deja aquí ese evento (EXITINTINFO) para completarla.
        pub inyectar: u64,
        /// Interrupciones externas pendientes (bit n = vector n).
        pub pendientes: [u64; 4],
        /// Hay una NMI pendiente.
        pub nmi_pendiente: u32,
        /// El invitado está atendiendo una NMI (no recibe otra hasta su IRET).
        pub nmi_bloqueadas: u32,
        /// El invitado está en la sombra de interrupciones de una instrucción.
        pub sombra: u32,
        pub _relleno: u32,
    }

    /// Detalle de la última salida (`estado::SALIDA`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct DetalleSalida {
        /// Código de salida de SVM (`u64::MAX` = estado inválido); en Intel el
        /// núcleo traduce el suyo a este y a sus `info1` e `info2`.
        pub codigo: u64,
        pub info1: u64,
        pub info2: u64,
        /// EXITINTINFO: evento que el invitado estaba entregando.
        pub info_interrupcion: u64,
        /// Instrucción siguiente (0 si la salida no la da).
        pub rip_siguiente: u64,
        /// Dirección física del invitado en fallos de la tabla anidada.
        pub direccion_fisica: u64,
        /// Bytes de la instrucción que leyó la decodificación asistida (0..=15).
        pub bytes_instruccion: u32,
        pub _relleno: u32,
        pub instruccion: [u8; 16],
    }

    const _: () = {
        assert!(core::mem::size_of::<RegistrosInvitado>() == 18 * 8);
        assert!(core::mem::size_of::<SegmentoInvitado>() == 16);
        assert!(core::mem::size_of::<SistemaInvitado>() == 10 * 16 + 20 * 8 + 8);
        assert!(core::mem::size_of::<ControlInvitado>() == 24);
        assert!(core::mem::size_of::<EventosInvitado>() == 8 + 32 + 16);
        assert!(core::mem::size_of::<DetalleSalida>() == 6 * 8 + 8 + 16);
    };}

// --- Seguridad -------------------------------------------------------------------

/// Un evento del registro de seguridad del núcleo (`SeguridadLeer`). 64 bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventoSeguridad {
    /// Número del evento: crece de a uno desde 0 en cada arranque.
    pub secuencia: u64,
    /// Instante monotónico en nanosegundos.
    pub instante_ns: i64,
    /// `evento_seguridad::*`.
    pub tipo: u32,
    /// CPU donde ocurrió.
    pub cpu: u32,
    /// Identificador del proceso involucrado (0 = el núcleo).
    pub proceso: u64,
    /// Identificador del hilo involucrado (0 = ninguno).
    pub hilo: u64,
    /// Detalle según el tipo (ver `evento_seguridad`).
    pub datos: [u64; 3],
}

/// Tipos de `EventoSeguridad` y qué lleva cada uno en `datos`.
pub mod evento_seguridad {
    /// Bit de `datos[0]` que dice que la violación ocurrió en modo núcleo.
    pub const EN_NUCLEO: u64 = 1 << 32;

    /// Excepción de protección de flujo de control (#CP, vector 21): la pila
    /// sombra no coincidió. `datos[0]` = código de error | `EN_NUCLEO`;
    /// `datos[1]` = rip; `datos[2]` = puntero de la pila sombra.
    pub const PILA_SOMBRA: u32 = 1;
    /// El núcleo intentó ejecutar una página de usuario (SMEP). `datos[0]` =
    /// código del fallo de página | `EN_NUCLEO`; `datos[1]` = rip; `datos[2]` = CR2.
    pub const SMEP: u32 = 2;
    /// El núcleo tocó datos de usuario fuera de una ventana de copia (SMAP).
    /// Mismos datos que `SMEP`.
    pub const SMAP: u32 = 3;
    /// Ejecución en una página sin permiso de ejecutar (NX). `datos[0]` =
    /// código del fallo de página (| `EN_NUCLEO`); `datos[1]` = rip; `datos[2]` = CR2.
    pub const NX: u32 = 4;
    /// Se negó un mapeo o un cambio de permisos que pedía escribir y ejecutar a
    /// la vez (W^X). `datos[0]` = permisos pedidos (`mapeo::*`); `datos[1]` =
    /// dirección; `datos[2]` = largo.
    pub const W_X: u32 = 5;
    /// Una llamada terminó en `SinDerechos` (manija sin el derecho pedido o
    /// recurso de otra parte). `datos[0]` = número de llamada; `datos[1]` y
    /// `datos[2]` = sus dos primeros argumentos.
    pub const SIN_DERECHOS: u32 = 6;
    /// Un proceso terminó por un fallo que nadie atendió. `datos[0]` = vector;
    /// `datos[1]` = rip; `datos[2]` = dirección del fallo.
    pub const FALLO_PROGRAMA: u32 = 7;
    /// Un recurso privilegiado se usó para cambiar algo (derivar recursos,
    /// tomar aparatos o puertos, energía, variables de UEFI, máquinas
    /// virtuales, depuración del núcleo, suscripciones de seguridad).
    /// `datos[0]` = número de llamada; `datos[1]` y `datos[2]` = sus dos
    /// primeros argumentos.
    pub const CAMBIO_PRIVILEGIADO: u32 = 8;
    /// Un canario de pila del núcleo apareció roto (el núcleo cae en la
    /// pantalla de fallos). `datos[0]` = 1 protector del compilador, 2 canario
    /// al pie de una pila; `datos[1]` = dirección de retorno o base de la pila;
    /// `datos[2]` = valor encontrado.
    pub const CANARIO: u32 = 9;
    /// Evento de prueba (`SeguridadProbar` con `prueba_seguridad::EVENTO`).
    /// `datos[0]` = argumento de la prueba.
    pub const PRUEBA: u32 = 10;
    /// `AnclaLevantar` cambió las protecciones de la base levantadas de un
    /// proceso. `datos[0]` = máscara nueva (`proteccion_base`); `datos[1]` =
    /// la anterior; `datos[2]` = identificador del proceso.
    pub const ANCLA: u32 = 11;
    /// Mayor tipo conocido (`InfoSeguridad::por_tipo` tiene una cuenta por tipo).
    pub const MAXIMO: u32 = 11;
}

/// Bits de `InfoSeguridad::banderas`.
pub mod info_seguridad {
    /// El procesador declara pila sombra (CPUID 7.0 ECX bit 7, CET_SS).
    pub const CPU_PILA_SOMBRA: u64 = 1 << 0;
    /// Pilas sombra del núcleo encendidas (S_CET.SH_STK_EN).
    pub const PILA_SOMBRA_NUCLEO: u64 = 1 << 1;
    /// Pilas sombra de los hilos de usuario encendidas (U_CET.SH_STK_EN).
    pub const PILA_SOMBRA_USUARIO: u64 = 1 << 2;
    /// El núcleo se compiló con el protector de pila del compilador.
    pub const PROTECTOR_PILA: u64 = 1 << 3;
    /// El canario del protector de pila se eligió al azar en este arranque.
    pub const CANARIO_ELEGIDO: u64 = 1 << 4;
    /// Cada pila del núcleo lleva un canario al pie que se comprueba al cambiar de hilo.
    pub const CANARIO_PIE_PILAS: u64 = 1 << 5;
    /// Hay región persistente para el volcado de memoria.
    pub const VOLCADO_REGION: u64 = 1 << 6;
    /// En este arranque se entregó un volcado del arranque anterior.
    pub const VOLCADO_PREVIO: u64 = 1 << 7;
    /// La opción de arranque `probar_fallo=canario` está puesta.
    pub const PROBAR_FALLO_CANARIO: u64 = 1 << 8;
    /// La opción de arranque `probar_fallo=pila_sombra` está puesta.
    pub const PROBAR_FALLO_PILA_SOMBRA: u64 = 1 << 9;
    /// La pila sombra se apagó con la opción de arranque `pila_sombra=no`.
    pub const PILA_SOMBRA_APAGADA: u64 = 1 << 10;
}

/// Estado de las protecciones del núcleo (`SeguridadInfo`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoSeguridad {
    /// `info_seguridad::*`.
    pub banderas: u64,
    /// Secuencia del próximo evento (= eventos registrados en este arranque).
    pub proximo_evento: u64,
    /// Eventos que el anillo ya descartó por viejos.
    pub eventos_descartados: u64,
    /// Capacidad del anillo, en eventos.
    pub capacidad_anillo: u32,
    /// Suscripciones vivas (`SeguridadSuscribir`).
    pub suscripciones: u32,
    /// Veces que se comprobaron canarios al pie de las pilas al cambiar de hilo.
    pub comprobaciones_canario: u64,
    /// Pilas sombra del núcleo vivas (de hilos y de las IST).
    pub pilas_sombra_nucleo: u64,
    /// Pilas sombra de usuario creadas desde el arranque.
    pub pilas_sombra_usuario: u64,
    /// Bytes de la región persistente reservados para el volcado (0 = sin volcado).
    pub volcado_capacidad: u64,
    /// Bytes del volcado del arranque anterior entregado a `inicio` (0 = ninguno).
    pub volcado_previo: u64,
    /// Eventos registrados por tipo (índice = `evento_seguridad::*`; el 0 no se usa).
    pub por_tipo: [u64; 16],
}

/// Pruebas de `SeguridadProbar`.
pub mod prueba_seguridad {
    /// Llama a una función del núcleo con protector de pila y busca el canario
    /// en su marco. Devuelve cuántas palabras del marco tienen el canario (>= 1
    /// si el protector está activo; 0 si no). `NoSoportado` si el núcleo se
    /// compiló sin protector.
    pub const CANARIO: u32 = 1;
    /// Comprueba el canario al pie de la pila del núcleo de cada hilo vivo y de
    /// las pilas IST de la CPU. Devuelve cuántos comprobó (uno roto detiene el
    /// núcleo con la pantalla de fallos).
    pub const CANARIO_PILAS: u32 = 2;
    /// En una función del núcleo lee el puntero de la pila sombra y comprueba
    /// que la entrada de arriba sea su propia dirección de retorno. Devuelve el
    /// puntero de la pila sombra con el bit 63 apagado (es una dirección del
    /// núcleo y entera se leería como error); se recupera poniendo ese bit.
    /// `NoSoportado` si la pila sombra del núcleo está apagada.
    pub const PILA_SOMBRA_NUCLEO: u32 = 3;
    /// Arma un volcado de prueba (igual al del fallo, con la causa «prueba»)
    /// en memoria nueva y devuelve una manija de memoria de solo lectura con él.
    pub const VOLCADO: u32 = 4;
    /// Registra un evento `evento_seguridad::PRUEBA` con el argumento.
    /// Devuelve su secuencia.
    pub const EVENTO: u32 = 5;
    /// Rompe a propósito el canario de una función del núcleo: el núcleo debe
    /// caer en la pantalla de fallos por canario roto y dejar el volcado. Exige
    /// la opción de arranque `probar_fallo=canario`; si no, `SinDerechos`.
    pub const FALLO_CANARIO: u32 = 6;
    /// Rompe a propósito una dirección de retorno del núcleo: el núcleo debe
    /// caer en la pantalla de fallos por #CP y dejar el volcado. Exige
    /// `probar_fallo=pila_sombra` y la pila sombra del núcleo encendida.
    pub const FALLO_PILA_SOMBRA: u32 = 7;
}

/// Pila sombra de usuario de un hilo (`HiloPilaSombra`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InfoPilaSombra {
    /// Primera dirección de la región de la pila sombra (0 si no tiene).
    pub base: u64,
    /// Tamaño de la región en bytes.
    pub tamano: u64,
    /// Puntero de la pila sombra guardado del hilo (el de la CPU si es el que
    /// llama: al entrar al núcleo queda en `IA32_PL3_SSP`).
    pub ssp: u64,
    /// 1 si el hilo corre con la pila sombra encendida.
    pub activa: u32,
    pub _relleno: u32,
}

const _: () = {
    assert!(core::mem::size_of::<EventoSeguridad>() == 64);
    assert!(core::mem::size_of::<InfoSeguridad>() == 72 + 16 * 8);
    assert!(core::mem::size_of::<InfoPilaSombra>() == 32);
};
