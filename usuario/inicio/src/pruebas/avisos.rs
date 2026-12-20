//! Avisos asíncronos: manejador con pila alterna, envío a un hilo y a un
//! proceso, máscaras, pendientes, esperas interrumpidas, regreso con registros
//! cambiados, temporizador con aviso y RangoReparo.

use alloc::format;
use alloc::sync::Arc;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use biblioteca as nv;
use nv::avisos;
use nv::hilo;
use nv::interfaz::{MarcoAviso, MotivoAviso, mapeo, senales};
use nv::llamada;
use nv::tiempo::{self, Duracion, Instante};
use nv::{Canal, Error, Evento, Hilo, Proceso, Puerto, Temporizador};

use crate::apoyo::{Mapeo, plazo_ms, unir};
use crate::informe::{Con, Falla, Informe, R, dice, exigir};

const NUMEROS: usize = 64;
/// Aviso que el manejador usa para cambiar el resultado de la espera
/// interrumpida.
const AVISO_CANCELAR: u32 = 20;

static CUENTA: [AtomicU32; NUMEROS] = [const { AtomicU32::new(0) }; NUMEROS];
static DATO: [AtomicU64; NUMEROS] = [const { AtomicU64::new(0) }; NUMEROS];
static REMITENTE: [AtomicU64; NUMEROS] = [const { AtomicU64::new(0) }; NUMEROS];
static MARCO: [AtomicUsize; NUMEROS] = [const { AtomicUsize::new(0) }; NUMEROS];
static MOMENTO: [AtomicI64; NUMEROS] = [const { AtomicI64::new(0) }; NUMEROS];
static MASCARA_ANTERIOR: [AtomicU64; NUMEROS] = [const { AtomicU64::new(0) }; NUMEROS];

/// El manejador de todos los avisos de la prueba. Solo toca atómicos.
fn manejador(marco: &mut MarcoAviso) {
    if marco.motivo != MotivoAviso::Aviso {
        return;
    }
    let n = marco.numero as usize;
    if n >= NUMEROS {
        return;
    }
    DATO[n].store(marco.dato, Ordering::Release);
    REMITENTE[n].store(marco.remitente, Ordering::Release);
    MARCO[n].store(marco as *mut MarcoAviso as usize, Ordering::Release);
    MOMENTO[n].store(tiempo::monotonico(), Ordering::Release);
    MASCARA_ANTERIOR[n].store(marco.mascara_anterior, Ordering::Release);
    if marco.numero == AVISO_CANCELAR {
        marco.registros.rax = (-(Error::Cancelado as i64)) as u64;
    }
    CUENTA[n].fetch_add(1, Ordering::SeqCst);
}

fn reiniciar(numero: u32) {
    CUENTA[numero as usize].store(0, Ordering::SeqCst);
}

fn cuenta(numero: u32) -> u32 {
    CUENTA[numero as usize].load(Ordering::SeqCst)
}

/// Espera, durmiendo de a 1 ms, a que el aviso `numero` se haya entregado
/// `veces` veces.
fn esperar_entrega(numero: u32, veces: u32, ms: u64) -> bool {
    let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
    while cuenta(numero) < veces {
        if limite.vencido() {
            return false;
        }
        hilo::dormir(Duracion::desde_ms(1));
    }
    true
}

/// Estado de preparación de un hilo receptor: 0 = preparándose, 1 = listo;
/// si falla, el paso que falló (2 = AvisoConfigurar, 3 = AvisoMascara) y el
/// error, para mostrarlos completos.
struct Preparacion {
    estado: AtomicU32,
    error: AtomicI64,
}

impl Preparacion {
    fn nueva() -> Arc<Preparacion> {
        Arc::new(Preparacion { estado: AtomicU32::new(0), error: AtomicI64::new(0) })
    }

    /// En el hilo receptor: registra el manejador, lo activa con pila alterna
    /// de `pila` bytes y desbloquea todos los avisos. Devuelve `false` si algo
    /// falló (queda anotado).
    fn preparar(&self, pila: usize) -> bool {
        avisos::registrar(manejador);
        let (paso, resultado) = match avisos::activar(pila) {
            Err(e) => (2, Err(e)),
            Ok(()) => (3, avisos::desbloquear(avisos::TODOS).map(|_| ())),
        };
        match resultado {
            Ok(()) => {
                self.estado.store(1, Ordering::Release);
                true
            }
            Err(e) => {
                self.error.store(e as i64, Ordering::Release);
                self.estado.store(paso, Ordering::Release);
                false
            }
        }
    }

    /// Espera hasta `ms` a que el receptor quede listo; si falló, devuelve su
    /// paso y su error.
    fn esperar(&self, quien: &str, ms: u64) -> Result<(), Falla> {
        let limite = Instante::ahora().mas(Duracion::desde_ms(ms));
        loop {
            match self.estado.load(Ordering::Acquire) {
                0 => {}
                1 => return Ok(()),
                paso => {
                    let codigo = self.error.load(Ordering::Acquire);
                    let llamada = if paso == 2 { "AvisoConfigurar" } else { "AvisoMascara" };
                    let texto = format!("{} falló al prepararse: {}", quien, llamada);
                    return Err(match Error::desde_codigo(-codigo) {
                        Some(error) => Falla::con_error(texto, error),
                        None => Falla::texto(format!("{} (código {})", texto, codigo)),
                    });
                }
            }
            exigir(!limite.vencido(), || format!("{} no quedó listo en {} ms", quien, ms))?;
            hilo::ceder();
        }
    }
}

// Función en ensamblador que lee un byte y lo copia; si la lectura falla, el
// núcleo continúa en `reparo` con `rax = -DireccionInvalida`.
global_asm!(
    ".pushsection .text.inicio_reparo,\"ax\",@progbits",
    ".global inicio_leer_reparado",
    ".type inicio_leer_reparado,@function",
    "inicio_leer_reparado:",
    "    movzx ecx, byte ptr [rdi]",
    ".global inicio_leer_reparado_fin",
    "inicio_leer_reparado_fin:",
    "    mov byte ptr [rsi], cl",
    "    xor eax, eax",
    "    ret",
    ".global inicio_leer_reparado_reparo",
    "inicio_leer_reparado_reparo:",
    "    ret",
    ".size inicio_leer_reparado, . - inicio_leer_reparado",
    ".popsection",
);

unsafe extern "C" {
    /// Copia un byte de `origen` a `destino`; devuelve 0 o `-DireccionInvalida`.
    fn inicio_leer_reparado(origen: *const u8, destino: *mut u8) -> i64;
    fn inicio_leer_reparado_fin();
    fn inicio_leer_reparado_reparo();
}

pub fn ejecutar(informe: &mut Informe) {
    informe.seccion("avisos");
    informe.probar("AvisoConfigurar y envío a sí mismo (pila alterna)", a_si_mismo);
    informe.probar("AvisoEnviarProceso", al_proceso);
    informe.probar("Máscaras, pendientes y AvisoTomar", mascaras);
    informe.probar("Entrega asíncrona a un hilo que corre", asincrono);
    informe.probar("Espera interrumpida: Dormir", || interrumpida(Caso::Dormir));
    informe.probar("Espera interrumpida: FutexEsperar", || interrumpida(Caso::Futex));
    informe.probar("Espera interrumpida: ObjetoEsperar", || interrumpida(Caso::Objeto));
    informe.probar("Espera interrumpida: ObjetoEsperarVarios", || interrumpida(Caso::Varios));
    informe.probar("Espera interrumpida: PuertoEsperar", || interrumpida(Caso::Puerto));
    informe.probar("Espera interrumpida: espera de canal", || interrumpida(Caso::Canal));
    informe.probar("Espera interrumpida: CanalLlamar", || interrumpida(Caso::Llamar));
    informe.probar("AvisoVolver con los registros cambiados", volver_cambiado);
    informe.probar("Temporizador con aviso", temporizador_con_aviso);
    informe.probar("RangoReparo", rango_reparo);
    informe.probar("AvisoConfigurar: quitar el manejador", sin_manejador);
}

fn a_si_mismo() -> R {
    avisos::registrar(manejador);
    avisos::activar(64 * 1024).en("AvisoConfigurar")?;
    avisos::desbloquear(avisos::TODOS).en("AvisoMascara")?;
    let yo = Hilo::actual().en("HiloActual")?;
    let id = yo.id().en("propiedad ID")?;
    reiniciar(5);
    let inicio = tiempo::monotonico();
    avisos::enviar(&yo, 5, 0xAB_CDEF).en("AvisoEnviar")?;
    exigir(esperar_entrega(5, 1, 200), || "el aviso enviado a sí mismo no llegó al manejador".into())?;
    let llegada = MOMENTO[5].load(Ordering::Acquire) - inicio;
    exigir(DATO[5].load(Ordering::Acquire) == 0xAB_CDEF, || {
        format!("el dato llegó como {:#x}", DATO[5].load(Ordering::Acquire))
    })?;
    let remitente = REMITENTE[5].load(Ordering::Acquire);
    exigir(remitente == id, || {
        format!("el remitente es {} y el hilo que lo envió es {}", remitente, id)
    })?;
    // El marco debe estar en la pila alterna: otra región distinta de la pila del hilo.
    let local = 0u8;
    let marco = MARCO[5].load(Ordering::Acquire) as u64;
    let espacio = nv::memoria::espacio_bruto();
    let region_marco = llamada::espacio_consultar(espacio, marco).en("EspacioConsultar(marco)")?;
    let region_pila = llamada::espacio_consultar(espacio, &local as *const u8 as u64)
        .en("EspacioConsultar(pila)")?;
    exigir(region_marco.inicio != region_pila.inicio, || {
        format!("el marco del aviso está en la misma región que la pila ({:#x})", region_pila.inicio)
    })?;
    exigir(region_marco.largo >= 64 * 1024, || {
        format!("la pila alterna mide {} bytes y se pidieron 65536", region_marco.largo)
    })?;
    let mala = avisos::enviar(&yo, 0, 0);
    exigir(mala.is_err(), || "el aviso número 0 se aceptó".into())?;
    let mascara = MASCARA_ANTERIOR[5].load(Ordering::Acquire);
    Ok(dice(
        "activó el manejador con 64 KiB de pila alterna y se envió el aviso 5 con dato",
        format!(
            "llegó a los {} µs con dato y remitente correctos, marco en la pila alterna ({:#x}, {} KiB), máscara anterior {:#x}; aviso 0: {:?}",
            llegada / 1000,
            region_marco.inicio,
            region_marco.largo / 1024,
            mascara,
            mala.err()
        ),
    ))
}

fn al_proceso() -> R {
    let proceso = Proceso::actual().en("ProcesoActual")?;
    reiniciar(6);
    avisos::enviar_proceso(&proceso, 6, 0x66).en("AvisoEnviarProceso")?;
    exigir(esperar_entrega(6, 1, 300), || {
        "el aviso enviado al proceso no lo recibió ningún hilo".into()
    })?;
    exigir(DATO[6].load(Ordering::Acquire) == 0x66, || "el dato del aviso de proceso llegó mal".into())?;
    Ok(dice(
        "envió el aviso 6 al proceso (los demás hilos lo tienen enmascarado)",
        "lo recibió el hilo que no lo bloquea, con su dato",
    ))
}

fn mascaras() -> R {
    let yo = Hilo::actual().en("HiloActual")?;
    reiniciar(7);
    let anterior = avisos::bloquear(avisos::bit(7)).en("AvisoMascara(bloquear)")?;
    let actual = avisos::mascara_actual().en("AvisoMascara")?;
    exigir(actual & avisos::bit(7) != 0, || format!("tras bloquear el 7 la máscara es {:#x}", actual))?;
    avisos::enviar(&yo, 7, 0x70).en("AvisoEnviar")?;
    hilo::dormir(Duracion::desde_ms(5));
    exigir(cuenta(7) == 0, || "un aviso bloqueado se entregó".into())?;
    let pendientes = avisos::pendientes().en("AvisoPendientes")?;
    exigir(pendientes & avisos::bit(7) != 0, || format!("pendientes = {:#x}", pendientes))?;
    // Dos envíos del mismo número se funden en uno.
    avisos::enviar(&yo, 7, 0x71).en("AvisoEnviar")?;
    let tomado = avisos::tomar(avisos::bit(7)).en("AvisoTomar")?;
    exigir(tomado.map(|a| a.numero) == Some(7), || format!("AvisoTomar devolvió {:?}", tomado))?;
    let otra = avisos::tomar(avisos::bit(7)).en("AvisoTomar")?;
    exigir(otra.is_none(), || "dos envíos del mismo aviso no se fundieron en uno".into())?;
    let limpio = avisos::pendientes().en("AvisoPendientes")?;
    exigir(limpio & avisos::bit(7) == 0, || "tomar no limpió el pendiente".into())?;
    // Al desbloquear, un aviso pendiente se entrega.
    avisos::enviar(&yo, 7, 0x72).en("AvisoEnviar")?;
    avisos::desbloquear(avisos::bit(7)).en("AvisoMascara(desbloquear)")?;
    exigir(esperar_entrega(7, 1, 200), || "al desbloquear, el aviso pendiente no se entregó".into())?;
    exigir(DATO[7].load(Ordering::Acquire) == 0x72, || "se entregó un dato que no es el último".into())?;
    let _ = anterior;
    Ok(dice(
        "bloqueó el aviso 7, lo envió dos veces, lo tomó, lo envió otra vez y lo desbloqueó",
        "no se entrega bloqueado, queda pendiente, los envíos repetidos se funden, AvisoTomar lo consume y al desbloquear llega",
    ))
}

fn asincrono() -> R {
    const PRIMERO: u32 = 10;
    const ULTIMO: u32 = 14;
    for n in PRIMERO..=ULTIMO {
        reiniciar(n);
    }
    let lista = Preparacion::nueva();
    let l = Arc::clone(&lista);
    let girando = Arc::new(AtomicBool::new(true));
    let g = Arc::clone(&girando);
    let trabajador = hilo::lanzar("recibe-avisos", move || {
        if !l.preparar(32 * 1024) {
            return -1;
        }
        let mut vueltas = 0u64;
        while g.load(Ordering::Acquire) {
            vueltas = vueltas.wrapping_add(1);
            core::hint::spin_loop();
        }
        (vueltas & 0xff) as i64
    })
    .en("HiloCrear")?;
    lista.esperar("el hilo receptor", 1000)?;
    let inicio = tiempo::monotonico();
    for n in PRIMERO..=ULTIMO {
        avisos::enviar(trabajador.hilo(), n, u64::from(n) * 3).en("AvisoEnviar")?;
    }
    let mut peor = 0i64;
    for n in PRIMERO..=ULTIMO {
        exigir(esperar_entrega(n, 1, 500), || format!("el aviso {} no llegó al hilo que corre", n))?;
        exigir(DATO[n as usize].load(Ordering::Acquire) == u64::from(n) * 3, || {
            format!("el aviso {} llegó con otro dato", n)
        })?;
        peor = peor.max(MOMENTO[n as usize].load(Ordering::Acquire) - inicio);
    }
    girando.store(false, Ordering::Release);
    unir(trabajador, 2000)?;
    Ok(dice(
        "envió 5 avisos distintos (10 a 14) a un hilo que gira sin hacer llamadas",
        format!("los 5 llegaron con su dato; el último a los {} µs", peor / 1000),
    ))
}

#[derive(Clone, Copy)]
enum Caso {
    Dormir,
    Futex,
    Objeto,
    Varios,
    Puerto,
    Canal,
    Llamar,
}

/// Espera en un hilo con manejador, le envía un aviso y devuelve el resultado
/// de la espera.
fn espera_con_aviso(caso: Caso, numero: u32) -> Result<(Option<Error>, i64), Falla> {
    reiniciar(numero);
    let lista = Preparacion::nueva();
    let l = Arc::clone(&lista);
    let trabajador = hilo::lanzar("espera-con-aviso", move || {
        if !l.preparar(32 * 1024) {
            return -1;
        }
        let plazo = plazo_ms(3000);
        let resultado: Result<(), Error> = match caso {
            Caso::Dormir => llamada::dormir(plazo),
            Caso::Futex => {
                let palabra = AtomicU32::new(0);
                llamada::futex_esperar(&palabra, 0, plazo, 0)
            }
            Caso::Objeto => match Evento::crear() {
                Ok(e) => e.esperar(senales::SENALADO, plazo).map(|_| ()),
                Err(e) => Err(e),
            },
            Caso::Varios => match Evento::crear() {
                Ok(e) => {
                    let mut elementos = [nv::interfaz::ElementoEspera {
                        manija: e.en_bruto(),
                        senales: senales::SENALADO,
                        observadas: 0,
                        _relleno: 0,
                    }];
                    llamada::objeto_esperar_varios(&mut elementos, plazo).map(|_| ())
                }
                Err(e) => Err(e),
            },
            Caso::Puerto => match Puerto::crear() {
                Ok(p) => p.esperar_uno(plazo).map(|_| ()),
                Err(e) => Err(e),
            },
            Caso::Canal => match Canal::crear() {
                Ok((a, _otro)) => a.esperar(senales::LEGIBLE, plazo).map(|_| ()),
                Err(e) => Err(e),
            },
            Caso::Llamar => match Canal::crear() {
                Ok((a, _otro)) => a.llamar(b"nadie contesta", plazo).map(|_| ()),
                Err(e) => Err(e),
            },
        };
        match resultado {
            Ok(()) => 0,
            Err(e) => e as i64,
        }
    })
    .en("HiloCrear")?;
    lista.esperar("el hilo de la espera", 1000)?;
    hilo::dormir(Duracion::desde_ms(20));
    let enviado = tiempo::monotonico();
    avisos::enviar(trabajador.hilo(), numero, 0x1).en("AvisoEnviar")?;
    let codigo = unir(trabajador, 5000)?;
    let tardo = tiempo::monotonico() - enviado;
    let error = if codigo <= 0 { None } else { Error::desde_codigo(-codigo) };
    exigir(codigo >= 0, || format!("el hilo de la espera falló al prepararse con {}", codigo))?;
    exigir(esperar_entrega(numero, 1, 200), || {
        format!("el manejador no corrió para el aviso {}", numero)
    })?;
    Ok((error, tardo))
}

fn interrumpida(caso: Caso) -> R {
    let (error, tardo) = espera_con_aviso(caso, 13)?;
    exigir(error == Some(Error::Interrumpido), || {
        format!(
            "la espera terminó con {:?} y debía terminar con Interrumpido (tras {} ms)",
            error,
            tardo / 1_000_000
        )
    })?;
    Ok(dice(
        "un hilo con manejador espera 3 s y se le envía un aviso a los 20 ms",
        format!("la espera terminó con Interrumpido {} µs después del envío", tardo / 1000),
    ))
}

fn volver_cambiado() -> R {
    let (error, tardo) = espera_con_aviso(Caso::Dormir, AVISO_CANCELAR)?;
    exigir(error == Some(Error::Cancelado), || {
        format!(
            "el manejador puso rax = -Cancelado en el marco y la espera terminó con {:?} (tras {} ms)",
            error,
            tardo / 1_000_000
        )
    })?;
    Ok(dice(
        "el manejador cambió rax del marco a -Cancelado antes de AvisoVolver",
        format!("la llamada interrumpida devolvió Cancelado ({} µs tras el envío)", tardo / 1000),
    ))
}

fn temporizador_con_aviso() -> R {
    const NUMERO: u32 = 9;
    reiniciar(NUMERO);
    let yo = Hilo::actual().en("HiloActual")?;
    let temporizador = Temporizador::crear_con_aviso(&yo, NUMERO).en("TemporizadorCrear(aviso)")?;
    let plazo = Instante::ahora().mas(Duracion::desde_ms(8));
    temporizador.armar(plazo.plazo(), 0).en("TemporizadorArmar")?;
    exigir(esperar_entrega(NUMERO, 1, 500), || "el temporizador venció y no llegó el aviso".into())?;
    let retraso = MOMENTO[NUMERO as usize].load(Ordering::Acquire) - plazo.como_ns();
    exigir(retraso > -2_000, || format!("el aviso llegó {} ns antes del plazo", -retraso))?;
    Ok(dice(
        "un temporizador armado a 8 ms que envía el aviso 9 al hilo",
        format!("el aviso llegó {} µs después del plazo", retraso / 1000),
    ))
}

fn rango_reparo() -> R {
    let inicio = inicio_leer_reparado as *const () as u64;
    let fin = inicio_leer_reparado_fin as *const () as u64;
    let reparo = inicio_leer_reparado_reparo as *const () as u64;
    // SEGURIDAD: el rango es una sola instrucción de lectura y el reparo es un
    // `ret` que devuelve `rax` tal como lo deja el núcleo; ambos son código de
    // este programa que tolera continuar en el reparo desde esa instrucción.
    unsafe { llamada::rango_reparo(inicio, fin, reparo) }.en("RangoReparo")?;
    let resultado = (|| -> Result<(), Falla> {
        let mut destino = 0u8;
        let origen = 0x5Au8;
        // SEGURIDAD: ambos punteros son de variables locales válidas.
        let bien = unsafe { inicio_leer_reparado(&origen, &mut destino) };
        exigir(bien == 0 && destino == 0x5A, || {
            format!("la lectura válida devolvió {} y copió {:#x}", bien, destino)
        })?;
        let esperado = -(Error::DireccionInvalida as i64);
        // SEGURIDAD: la lectura de la dirección nula falla y el núcleo la
        // reparta al reparo registrado en lugar de provocar una excepción.
        let nula = unsafe { inicio_leer_reparado(core::ptr::null(), &mut destino) };
        exigir(nula == esperado, || {
            format!("leer la dirección 0 devolvió {} y debía devolver {}", nula, esperado)
        })?;
        let memoria = nv::Memoria::crear(4096).en("MemoriaCrear")?;
        let guarda = Mapeo::de(&memoria, 4096, mapeo::LEER)?;
        // SEGURIDAD: se quita el permiso de lectura de un mapeo propio que
        // nadie más usa, para que su lectura falle sin excepción.
        unsafe { nv::memoria::proteger(guarda.direccion(), 4096, 0) }.en("EspacioProteger(sin permisos)")?;
        // SEGURIDAD: la lectura fallida se reparte al reparo.
        let sin_permiso = unsafe { inicio_leer_reparado(guarda.direccion() as *const u8, &mut destino) };
        exigir(sin_permiso == esperado, || {
            format!("leer una página sin permisos devolvió {} y debía devolver {}", sin_permiso, esperado)
        })?;
        Ok(())
    })();
    // SEGURIDAD: reparo 0 quita el rango registrado arriba.
    let quitado = unsafe { llamada::rango_reparo(inicio, fin, 0) };
    resultado?;
    quitado.en("RangoReparo(quitar)")?;
    Ok(dice(
        "leyó con un rango de reparo una dirección válida, la nula y una página sin permisos",
        "lectura válida bien; las dos inválidas devolvieron -DireccionInvalida sin excepción",
    ))
}

fn sin_manejador() -> R {
    let yo = Hilo::actual().en("HiloActual")?;
    avisos::quitar().en("AvisoConfigurar(quitar)")?;
    reiniciar(8);
    avisos::enviar(&yo, 8, 0x80).en("AvisoEnviar")?;
    hilo::dormir(Duracion::desde_ms(5));
    exigir(cuenta(8) == 0, || "sin manejador el aviso se entregó igual".into())?;
    let pendientes = avisos::pendientes().en("AvisoPendientes")?;
    exigir(pendientes & avisos::bit(8) != 0, || {
        format!("sin manejador el aviso debía quedar pendiente y pendientes = {:#x}", pendientes)
    })?;
    let tomado = avisos::tomar(avisos::bit(8)).en("AvisoTomar")?;
    exigir(tomado.map(|a| (a.numero, a.dato)) == Some((8, 0x80)), || {
        format!("AvisoTomar devolvió {:?}", tomado)
    })?;
    Ok(dice(
        "quitó el manejador y se envió el aviso 8",
        "queda pendiente sin entregarse y AvisoTomar lo entrega con su dato",
    ))
}
