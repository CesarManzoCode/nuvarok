//! Despacho de las llamadas al núcleo.
//!
//! Zona protegida: es la puerta de todo lo que pide un programa. Aquí se
//! decide si la llamada es del huésped (y entonces sale al anfitrión sin
//! ejecutarse), se acota el número contra ejecución especulativa y se elige
//! el manejador.
//!
//! La tabla de abajo nombra el manejador de cada `Llamada`; la función
//! `cubre_todas` hace que olvidar una llamada sea un error de compilación.
//! Cada llamada se cuenta en la CPU que la atendió.

use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::{CANTIDAD_LLAMADAS, Error, Llamada, SalidaHuesped};

use super::{Resultado, acotar_indice, dejar_resultado};
use super::{
    acpi, ancla, anfitrion, aparatos, avisos, comunicacion, depuracion, efi, energia, errores, estadisticas, medicion, memoria, objetos, procesador, respaldo, seguridad,
    tareas, tiempo, virtualizacion,
};
use crate::cpu::{LineaPropia, MAX_CPUS, MarcoInterrupcion, PorCpu};

/// Llamadas atendidas por cada CPU.
static CANTIDADES: PorCpu<LineaPropia<AtomicU64>> = PorCpu([const { LineaPropia(AtomicU64::new(0)) }; MAX_CPUS]);

/// Llamadas atendidas por la CPU `cpu` desde el arranque.
pub fn cantidad(cpu: usize) -> u64 {
    CANTIDADES.de(cpu).map_or(0, |contador| contador.load(Ordering::Relaxed))
}

/// Arma la tabla de despacho: una constante por número de llamada, el
/// `match` que llama a cada manejador y la comprobación de que están todas.
macro_rules! tabla_de_llamadas {
    ($($variante:ident => $manejador:path,)*) => {
        /// Número de cada llamada, para usarlo como patrón.
        #[allow(non_upper_case_globals)]
        mod numeros {
            use comun::llamadas::Llamada;
            $(pub const $variante: u64 = Llamada::$variante as u64;)*
        }

        /// Llama al manejador de `numero` (ya acotado a la tabla).
        fn llamar(numero: u64, marco: &mut MarcoInterrupcion) -> Resultado {
            match numero {
                $(numeros::$variante => $manejador(marco),)*
                _ => Err(Error::NoSoportado),
            }
        }

        /// No se llama nunca: no compila si alguna `Llamada` falta en la tabla.
        #[allow(dead_code)]
        fn cubre_todas(llamada: Llamada) {
            match llamada {
                $(Llamada::$variante)|* => {}
            }
        }
    };
}

tabla_de_llamadas! {
    ManijaCerrar => objetos::manija_cerrar,
    ManijaDuplicar => objetos::manija_duplicar,
    ManijaReemplazar => objetos::manija_reemplazar,
    ManijaInfo => objetos::manija_info,
    ObjetoEsperar => objetos::objeto_esperar,
    ObjetoEsperarVarios => objetos::objeto_esperar_varios,
    ObjetoEsperarAsincrono => objetos::objeto_esperar_asincrono,
    ObjetoCancelarEspera => objetos::objeto_cancelar_espera,
    ObjetoSenalar => objetos::objeto_senalar,
    ObjetoSenalarPar => objetos::objeto_senalar_par,
    ObjetoLeerPropiedad => objetos::objeto_leer_propiedad,
    ObjetoEscribirPropiedad => objetos::objeto_escribir_propiedad,
    ConsolaEscribir => objetos::consola_escribir,
    RegistroLeer => objetos::registro_leer,
    AzarObtener => objetos::azar_obtener,
    AzarAgregar => objetos::azar_agregar,
    RelojMonotonico => tiempo::reloj_monotonico,
    RelojPared => tiempo::reloj_pared,
    RelojParedFijar => tiempo::reloj_pared_fijar,
    RelojParedAjustar => tiempo::reloj_pared_ajustar,
    Dormir => tiempo::dormir,
    TemporizadorCrear => tiempo::temporizador_crear,
    TemporizadorArmar => tiempo::temporizador_armar,
    TemporizadorCancelar => tiempo::temporizador_cancelar,
    PaginaTiempo => memoria::pagina_tiempo,
    ProcesoCrear => tareas::proceso_crear,
    ProcesoIniciar => tareas::proceso_iniciar,
    ProcesoSalir => tareas::proceso_salir,
    ProcesoTerminar => tareas::proceso_terminar,
    ProcesoLeerMemoria => memoria::proceso_leer_memoria,
    ProcesoEscribirMemoria => memoria::proceso_escribir_memoria,
    ProcesoSimbolos => tareas::proceso_simbolos,
    ProcesoCanalExcepciones => avisos::proceso_canal_excepciones,
    ProcesoInfo => tareas::proceso_info,
    HiloCrear => tareas::hilo_crear,
    HiloIniciar => tareas::hilo_iniciar,
    HiloSalir => tareas::hilo_salir,
    HiloCeder => tareas::hilo_ceder,
    HiloPrioridad => tareas::hilo_prioridad,
    HiloAfinidad => tareas::hilo_afinidad,
    HiloLeerEstado => tareas::hilo_leer_estado,
    HiloEscribirEstado => tareas::hilo_escribir_estado,
    HiloSuspender => tareas::hilo_suspender,
    HiloInfo => tareas::hilo_info,
    HiloActual => tareas::hilo_actual,
    ProcesoActual => tareas::proceso_actual,
    HiloCanalExcepciones => avisos::hilo_canal_excepciones,
    GrupoCrear => tareas::grupo_crear,
    GrupoLimite => tareas::grupo_limite,
    GrupoTerminar => tareas::grupo_terminar,
    GrupoInfo => tareas::grupo_info,
    GrupoCanalExcepciones => avisos::grupo_canal_excepciones,
    AvisoConfigurar => avisos::aviso_configurar,
    AvisoMascara => avisos::aviso_mascara,
    AvisoEnviar => avisos::aviso_enviar,
    AvisoEnviarProceso => avisos::aviso_enviar_proceso,
    AvisoVolver => avisos::aviso_volver,
    AvisoPendientes => avisos::aviso_pendientes,
    HuespedEntrar => avisos::huesped_entrar,
    HuespedExpulsar => avisos::huesped_expulsar,
    AvisoTomar => avisos::aviso_tomar,
    RangoReparo => avisos::rango_reparo,
    MemoriaCrear => memoria::memoria_crear,
    MemoriaLeer => memoria::memoria_leer,
    MemoriaEscribir => memoria::memoria_escribir,
    MemoriaTamano => memoria::memoria_tamano,
    MemoriaRedimensionar => memoria::memoria_redimensionar,
    MemoriaOperar => memoria::memoria_operar,
    MemoriaClonar => memoria::memoria_clonar,
    MemoriaCache => memoria::memoria_cache,
    MemoriaFisica => memoria::memoria_fisica,
    MemoriaContigua => memoria::memoria_contigua,
    MemoriaOcupada => memoria::memoria_ocupada,
    EspacioMapear => memoria::espacio_mapear,
    EspacioDesmapear => memoria::espacio_desmapear,
    EspacioProteger => memoria::espacio_proteger,
    EspacioOperar => memoria::espacio_operar,
    EspacioConsultar => memoria::espacio_consultar,
    EspacioResidentes => memoria::espacio_residentes,
    PaginadorCrear => memoria::paginador_crear,
    PaginadorCrearMemoria => memoria::paginador_crear_memoria,
    PaginadorProveer => memoria::paginador_proveer,
    PaginadorOperar => memoria::paginador_operar,
    FutexEsperar => tareas::futex_esperar,
    FutexDespertar => tareas::futex_despertar,
    FutexMover => tareas::futex_mover,
    FutexCompartido => tareas::futex_compartido,
    CanalCrear => comunicacion::canal_crear,
    CanalEscribir => comunicacion::canal_escribir,
    CanalLeer => comunicacion::canal_leer,
    CanalLlamar => comunicacion::canal_llamar,
    PuertoCrear => comunicacion::puerto_crear,
    PuertoEsperar => comunicacion::puerto_esperar,
    PuertoEncolar => comunicacion::puerto_encolar,
    EventoCrear => comunicacion::evento_crear,
    ParEventosCrear => comunicacion::par_eventos_crear,
    AparatoEnumerar => aparatos::aparato_enumerar,
    AparatoObtener => aparatos::aparato_obtener,
    AparatoConfigLeer => aparatos::aparato_config_leer,
    AparatoConfigEscribir => aparatos::aparato_config_escribir,
    AparatoBar => aparatos::aparato_bar,
    AparatoInterrupcion => aparatos::aparato_interrupcion,
    AparatoDominioDma => aparatos::aparato_dominio_dma,
    AparatoBusMaestro => aparatos::aparato_bus_maestro,
    AparatoReiniciar => aparatos::aparato_reiniciar,
    AparatoCapacidadInterrupciones => aparatos::aparato_capacidad_interrupciones,
    DominioFijar => aparatos::dominio_fijar,
    InterrupcionEsperar => aparatos::interrupcion_esperar,
    InterrupcionConfirmar => aparatos::interrupcion_confirmar,
    InterrupcionVincular => aparatos::interrupcion_vincular,
    InterrupcionAfinidad => aparatos::interrupcion_afinidad,
    InterrupcionPlataforma => aparatos::interrupcion_plataforma,
    PuertosEs => aparatos::puertos_es,
    PantallaObtener => aparatos::pantalla_obtener,
    AcpiTabla => aparatos::acpi_tabla,
    AcpiEvaluar => aparatos::acpi_evaluar,
    RecursoDerivar => objetos::recurso_derivar,
    EnergiaApagar => energia::energia_apagar,
    EnergiaReiniciar => energia::energia_reiniciar,
    EnergiaSuspender => energia::energia_suspender,
    EnergiaFrecuencia => energia::energia_frecuencia,
    EnergiaInfo => energia::energia_info,
    EnergiaEventosObtener => energia::energia_eventos_obtener,
    EnergiaEventos => energia::energia_eventos,
    EnergiaNotificaciones => energia::energia_notificaciones,
    MedicionesCpu => medicion::mediciones_cpu,
    MedicionesSistema => medicion::mediciones_sistema,
    ContadoresCrear => medicion::contadores_crear,
    ContadoresLeer => medicion::contadores_leer,
    ContadoresControlar => medicion::contadores_controlar,
    TrazaControlar => medicion::traza_controlar,
    TrazaLeer => medicion::traza_leer,
    MaquinaCrear => virtualizacion::maquina_crear,
    MaquinaMapear => virtualizacion::maquina_mapear,
    MaquinaDesmapear => virtualizacion::maquina_desmapear,
    MaquinaTrampa => virtualizacion::maquina_trampa,
    ProcesadorVirtualCrear => virtualizacion::procesador_virtual_crear,
    ProcesadorVirtualCorrer => virtualizacion::procesador_virtual_correr,
    ProcesadorVirtualLeerEstado => virtualizacion::procesador_virtual_leer_estado,
    ProcesadorVirtualEscribirEstado => virtualizacion::procesador_virtual_escribir_estado,
    ProcesadorVirtualInterrumpir => virtualizacion::procesador_virtual_interrumpir,
    EfiVariableLeer => efi::efi_variable_leer,
    EfiVariableEscribir => efi::efi_variable_escribir,
    EfiVariableSiguiente => efi::efi_variable_siguiente,
    EfiVariableBorrar => efi::efi_variable_borrar,
    EfiVariablesInfo => efi::efi_variables_info,
    DepuradorProbar => medicion::depurador_probar,
    ProcesoCargar => tareas::proceso_cargar,
    ProcesoDarManija => tareas::proceso_dar_manija,
    AparatoEventos => aparatos::aparato_eventos,
    SeguridadLeer => seguridad::seguridad_leer,
    SeguridadSuscribir => seguridad::seguridad_suscribir,
    SeguridadInfo => seguridad::seguridad_info,
    SeguridadProbar => seguridad::seguridad_probar,
    HiloPilaSombra => seguridad::hilo_pila_sombra,
    EstadisticasListar => estadisticas::estadisticas_listar,
    EstadisticasLeer => estadisticas::estadisticas_leer,
    ErroresContadores => errores::errores_contadores,
    ErroresSuscribir => errores::errores_suscribir,
    ErroresAer => errores::errores_aer,
    AparatoErrores => errores::aparato_errores,
    ProcesadorInfo => procesador::procesador_info,
    ProcesadorAtaques => procesador::procesador_ataques,
    EnergiaAspm => energia::energia_aspm,
    HibernacionPreparar => energia::hibernacion_preparar,
    HibernacionLeer => energia::hibernacion_leer,
    HibernacionTerminar => energia::hibernacion_terminar,
    DepuracionConectar => depuracion::depuracion_conectar,
    DepuracionIntercambiar => depuracion::depuracion_intercambiar,
    RespaldoCrear => respaldo::respaldo_crear,
    RespaldoTomar => respaldo::respaldo_tomar,
    RespaldoCompletar => respaldo::respaldo_completar,
    RespaldoInfo => respaldo::respaldo_info,
    RespaldoRetirar => respaldo::respaldo_retirar,
    RespaldoPolitica => respaldo::respaldo_politica,
    RespaldoExpulsar => respaldo::respaldo_expulsar,
    RespaldoExcluir => respaldo::respaldo_excluir,
    PantallaCambiar => aparatos::pantalla_cambiar,
    RelojParedGuardar => tiempo::reloj_pared_guardar,
    AnclaInfo => ancla::ancla_info,
    AnclaLevantar => ancla::ancla_levantar,
    MsrLeer => ancla::msr_leer,
    MsrEscribir => ancla::msr_escribir,
    ConsolaInfo => objetos::consola_info,
    MedicionAnotar => medicion::medicion_anotar,
    MedicionLeer => medicion::medicion_leer,
    MedicionLlamadas => medicion::medicion_llamadas,
    MedicionEncender => medicion::medicion_encender,
    AcpiAparatoInfo => acpi::acpi_aparato_info,
    AcpiAparatoAbrir => acpi::acpi_aparato_abrir,
    AcpiAparatoEvaluar => acpi::acpi_aparato_evaluar,
    AcpiAparatoRecurso => acpi::acpi_aparato_recurso,
    AcpiAparatoOperar => acpi::acpi_aparato_operar,
    AcpiEspacioAtender => acpi::acpi_espacio_atender,
    AcpiReposoInfo => acpi::acpi_reposo_info,
    AcpiEc => acpi::acpi_ec,
    EquipoSmbios => acpi::equipo_smbios,
    AcpiPuertosConEc => acpi::acpi_puertos_con_ec,
    EnergiaMediciones => energia::energia_mediciones,
    MemoriaPolitica => memoria::memoria_politica,
    AparatoRanura => aparatos::aparato_ranura,
    AparatoBarTamano => aparatos::aparato_bar_tamano,
    AparatoVirtuales => aparatos::aparato_virtuales,
    Anfitrion => anfitrion::anfitrion,
    AnfitrionObjetos => anfitrion::anfitrion_objetos,
    AparatoDireccionFisica => aparatos::aparato_direccion_fisica,
    AparatoReinicioPropio => aparatos::aparato_reinicio_propio,
}

/// Atiende una llamada al núcleo (la llama `cpu::llamada_sistema` con
/// interrupciones habilitadas). Si el hilo está en modo huésped, la llamada
/// es del huésped: no se ejecuta y el hilo sale al anfitrión con
/// `SalidaHuesped::Llamada`.
pub fn despachar(marco: &mut MarcoInterrupcion) {
    CANTIDADES.actual().fetch_add(1, Ordering::Relaxed);
    // SEGURIDAD: nulo, o el hilo actual, que vive mientras corre.
    if let Some(hilo) = unsafe { crate::tareas::hilo_actual_crudo().as_ref() }
        && hilo.huesped().en_huesped()
    {
        crate::avisos::huesped::salir(marco, SalidaHuesped::Llamada);
        return;
    }
    let numero = marco.rax;
    crate::medicion::traza::registrar(crate::medicion::traza::categoria::LLAMADAS, crate::medicion::traza::tipo::LLAMADA, numero, 0);
    let (a0, a1) = (marco.rdi, marco.rsi);
    let desde = crate::medicion::muestreo::ahora();
    let resultado = if numero >= CANTIDAD_LLAMADAS as u64 {
        Err(Error::NoSoportado)
    } else {
        // `numero < CANTIDAD_LLAMADAS`, que cabe en `usize`.
        let acotado = acotar_indice(numero as usize, CANTIDAD_LLAMADAS) as u64;
        llamar(acotado, marco)
    };
    crate::medicion::muestreo::contar(usize::try_from(numero).unwrap_or(usize::MAX).min(CANTIDAD_LLAMADAS - 1), desde);
    anotar_seguridad(numero, a0, a1, &resultado);
    dejar_resultado(marco, numero, resultado);
}

/// Llamadas que cambian algo con un recurso privilegiado: cada una que
/// termina bien queda en el registro de seguridad.
const PRIVILEGIADAS: &[Llamada] = &[
    Llamada::RecursoDerivar,
    Llamada::AparatoObtener,
    Llamada::AparatoConfigEscribir,
    Llamada::AparatoDominioDma,
    Llamada::AparatoDireccionFisica,
    Llamada::AparatoBusMaestro,
    Llamada::AparatoReiniciar,
    Llamada::AparatoReinicioPropio,
    Llamada::AparatoRanura,
    Llamada::AparatoBarTamano,
    Llamada::AparatoVirtuales,
    Llamada::DominioFijar,
    Llamada::InterrupcionPlataforma,
    Llamada::PuertosEs,
    Llamada::AcpiPuertosConEc,
    Llamada::Anfitrion,
    Llamada::AnfitrionObjetos,
    Llamada::PantallaObtener,
    Llamada::AcpiEvaluar,
    Llamada::MemoriaFisica,
    Llamada::RelojParedFijar,
    Llamada::RelojParedAjustar,
    Llamada::EnergiaApagar,
    Llamada::EnergiaReiniciar,
    Llamada::EnergiaSuspender,
    Llamada::EnergiaFrecuencia,
    Llamada::TrazaControlar,
    Llamada::MaquinaCrear,
    Llamada::EfiVariableEscribir,
    Llamada::EfiVariableBorrar,
    Llamada::DepuradorProbar,
    Llamada::SeguridadSuscribir,
    Llamada::DepuracionConectar,
    Llamada::RespaldoCrear,
    Llamada::RespaldoPolitica,
    Llamada::RespaldoExcluir,
    Llamada::PantallaCambiar,
    Llamada::RelojParedGuardar,
    Llamada::AnclaLevantar,
    Llamada::MsrEscribir,
    Llamada::AcpiAparatoAbrir,
    Llamada::AcpiEspacioAtender,
];

/// Un bit por número de llamada, encendido en las de `PRIVILEGIADAS`: se mira
/// en cada llamada que termina bien.
static MAPA_PRIVILEGIADAS: [u64; CANTIDAD_LLAMADAS.div_ceil(64)] = {
    let mut mapa = [0u64; CANTIDAD_LLAMADAS.div_ceil(64)];
    let mut i = 0;
    while i < PRIVILEGIADAS.len() {
        let numero = PRIVILEGIADAS[i] as usize;
        mapa[numero / 64] |= 1u64 << (numero % 64);
        i += 1;
    }
    mapa
};

fn es_privilegiada(numero: u64) -> bool {
    let Some(numero) = usize::try_from(numero).ok().filter(|n| *n < CANTIDAD_LLAMADAS) else {
        return false;
    };
    let numero = acotar_indice(numero, CANTIDAD_LLAMADAS);
    MAPA_PRIVILEGIADAS[numero / 64] & (1u64 << (numero % 64)) != 0
}

/// Anota en el registro de seguridad las negaciones de derechos y los
/// cambios con recursos privilegiados.
fn anotar_seguridad(numero: u64, a0: u64, a1: u64, resultado: &Resultado) {
    use comun::llamadas::evento_seguridad::{CAMBIO_PRIVILEGIADO, SIN_DERECHOS};
    match resultado {
        Err(Error::SinDerechos) => crate::seguridad::registrar_llamada(SIN_DERECHOS, numero, a0, a1),
        Ok(_) if es_privilegiada(numero) => {
            crate::seguridad::registrar_llamada(CAMBIO_PRIVILEGIADO, numero, a0, a1)
        }
        _ => {}
    }
}
