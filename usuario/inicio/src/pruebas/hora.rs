//! Sincronización de la hora por red: lanza el servicio `hora` del paquete de
//! arranque y lo ejercita contra servidores NTP simulados aquí mismo, sobre el
//! bucle local de `red`, con desfases conocidos.
//!
//! El servicio se pone enseguida en modo de observación: mide y dice, pero no
//! toca el reloj. Solo una prueba lo deja corregir un desfase de 50 ms durante
//! unos segundos y después se devuelve el reloj a donde estaba. Al final, si
//! hay una interfaz con salida, se mide (sin tocar nada) contra servidores
//! públicos.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, papel, senales};
use nv::lanzar::{Archivo, Entrega, lanzar};
use nv::tiempo::{Duracion, Instante, monotonico, pared};
use nv::{Canal, Error, Inicio, Proceso, Recurso, hilo};

use hora::cliente::Cliente;
use hora::ntp::{self, Paquete};
use hora::protocolo::{Estado, InfoServidor, Politica, modo, papel as papel_ntp, rechazo};
use hora::{NOMBRE_ARCHIVO, NOMBRE_CANAL, NOMBRE_PROCESO, NOMBRE_RED, NOMBRE_RELOJ};
use red::protocolo::{familia, tipo_interfaz};
use red::SocketIp;

use super::red::Prueba as Red;
use crate::ctx::Ctx;
use crate::informe::{Falla, Informe, R, dice, exigir};

const LOCAL: [u8; 4] = [127, 0, 0, 1];
const PUERTO_BASE: u16 = 12_300;
const MS: i64 = 1_000_000;

trait En<T> {
    fn en(self, que: &str) -> Result<T, Falla>;
}

impl<T> En<T> for Result<T, Error> {
    fn en(self, que: &str) -> Result<T, Falla> {
        self.map_err(|e| Falla::con_error(que, e))
    }
}

/// Cómo contesta un servidor simulado.
#[derive(Clone, Copy)]
enum Modo {
    /// La hora de esta máquina más ese desfase.
    Hora(i64),
    Kod(&'static [u8; 4]),
    SinSincronizar,
    /// Contesta con un origen que no es el de la consulta.
    MarcaAjena,
}

struct Simulado {
    socket: SocketIp,
    puerto: u16,
    modo: Modo,
    consultas: u32,
}

impl Simulado {
    /// Contesta lo que haya llegado.
    fn atender(&mut self) -> Result<(), Falla> {
        loop {
            let d = match self.socket.leer() {
                Ok(d) => d,
                Err(red::ErrorRed::Sistema(Error::DebeEsperar)) => return Ok(()),
                // El servicio cierra su socket al vencer el plazo: la respuesta
                // tardía vuelve como «puerto inalcanzable».
                Err(red::ErrorRed::PuertoInalcanzable) => continue,
                Err(e) => return Err(Falla::texto(format!("leer el socket del servidor simulado {}: {}", self.puerto, e))),
            };
            let llegada = pared();
            let consulta = Paquete::leer(&d.datos).ok_or_else(|| Falla::texto(format!("consulta de {} bytes", d.datos.len())))?;
            exigir(consulta.modo == ntp::MODO_CLIENTE && consulta.version == 4, || {
                format!("la consulta no es NTP 4 de cliente: {:?}", consulta)
            })?;
            exigir(consulta.transmision != 0 && consulta.origen == 0 && consulta.recepcion == 0, || {
                format!("la consulta lleva más que una marca al azar: {:?}", consulta)
            })?;
            self.consultas += 1;
            let mut r = Paquete {
                version: 4,
                modo: ntp::MODO_SERVIDOR,
                estrato: 2,
                precision: -20,
                origen: consulta.transmision,
                referencia_id: LOCAL,
                ..Paquete::default()
            };
            let desfase = match self.modo {
                Modo::Hora(d) => d,
                _ => 0,
            };
            r.recepcion = ntp::marca_desde_ns(llegada + desfase);
            match self.modo {
                Modo::Kod(codigo) => {
                    r.estrato = 0;
                    r.referencia_id = *codigo;
                }
                Modo::SinSincronizar => r.li = ntp::LI_SIN_SINCRONIZAR,
                Modo::MarcaAjena => r.origen = consulta.transmision.wrapping_add(1),
                Modo::Hora(_) => {}
            }
            r.transmision = ntp::marca_desde_ns(pared() + desfase);
            self.socket
                .enviar_a(d.remoto, &r.a_bytes())
                .map_err(|e| Falla::texto(format!("contestar a {}: {}", d.remoto, e)))?;
        }
    }
}

struct Servicio {
    cliente: Cliente,
    proceso: Proceso,
}

fn simulado(red: &Red, k: u16, modo: Modo) -> Result<Simulado, Falla> {
    let puerto = PUERTO_BASE + k;
    let socket = red
        .cliente()
        .abrir_udp_ip(puerto, 0, u32::from(familia::IPV4))
        .map_err(|e| Falla::texto(format!("abrir el puerto {}: {}", puerto, e)))?;
    Ok(Simulado { socket, puerto, modo, consultas: 0 })
}

/// Atiende a los simulados hasta que `listo` diga que sí, o vence el plazo.
fn servir_hasta(
    s: &Servicio,
    simulados: &mut [Simulado],
    plazo: Duracion,
    mut listo: impl FnMut(&Estado, &[InfoServidor]) -> bool,
) -> Result<(Estado, Vec<InfoServidor>), Falla> {
    let fin = Instante::ahora().mas(plazo);
    let mut proxima = Instante::ahora();
    loop {
        for sim in simulados.iter_mut() {
            sim.atender()?;
        }
        if proxima.vencido() {
            proxima = Instante::ahora().mas(Duracion::desde_ms(100));
            let estado = s.cliente.estado().en("hora: ESTADO")?;
            let servidores = s.cliente.servidores().en("hora: SERVIDORES")?;
            if listo(&estado, &servidores) {
                return Ok((estado, servidores));
            }
            if fin.vencido() {
                return Err(Falla::texto(format!(
                    "no ocurrió en {}; estado {:?}; servidores {:?}",
                    plazo, estado, servidores
                )));
            }
        }
        hilo::dormir(Duracion::desde_ms(1));
    }
}

fn describir(i: &InfoServidor) -> String {
    let papel = match i.papel {
        papel_ntp::FALSO => "falso",
        papel_ntp::APARTADO => "apartado",
        papel_ntp::COMBINADO => "combinado",
        papel_ntp::ELEGIDO => "elegido",
        _ => "sin datos",
    };
    format!(
        "«{}» {}: {}{}, estrato {}, desfase {} us, retardo {} us, variación {} us, alcance {:#04x}, cada {} s, {}/{} respuestas, {} rechazadas (motivo {}){}",
        i.nombre,
        i.direccion,
        papel,
        if i.descartado { " (descartado)" } else { "" },
        i.estrato,
        i.desfase_ns / 1000,
        i.retardo_ns / 1000,
        i.variacion_ns / 1000,
        i.alcance,
        i.intervalo_s,
        i.aceptados,
        i.enviados,
        i.rechazados,
        i.rechazo,
        if i.kod == [0; 4] { String::new() } else { format!(", KoD «{}»", String::from_utf8_lossy(&i.kod)) }
    )
}

fn arrancar(ctx: &Ctx, programas: &[ProgramaInicial], red: &Red, detalle: &mut Vec<String>, salida: &mut Option<Servicio>) -> R {
    let programa = programas
        .iter()
        .find(|p| p.nombre.eq_ignore_ascii_case(NOMBRE_ARCHIVO))
        .ok_or_else(|| Falla::con_error(format!("el paquete de arranque no trae «{}»", NOMBRE_ARCHIVO), Error::NoEncontrado))?;
    let raiz = ctx.raiz()?;
    let reloj = raiz.derivar(TipoRecurso::Reloj).en("RecursoDerivar(Reloj)")?;
    let energia = raiz.derivar(TipoRecurso::Energia).en("RecursoDerivar(Energia)")?;
    let canal_red = red.conectar_canal()?;
    let (propio, del_servicio) = Canal::crear().en("CanalCrear")?;
    let entrega = |manija: nv::Manija, papel: u32, indice: u32, nombre: &str| Entrega { manija, papel, indice, nombre: String::from(nombre) };
    let entregas = vec![
        entrega(del_servicio.en_manija(), papel::CANAL, 0, NOMBRE_CANAL),
        entrega(canal_red.en_manija(), papel::CANAL, 0, NOMBRE_RED),
        entrega(reloj.en_manija(), papel::RECURSO, TipoRecurso::Reloj as u32, NOMBRE_RELOJ),
        entrega(energia.en_manija(), papel::RECURSO, TipoRecurso::Energia as u32, nv::energia::NOMBRE_ENTREGA),
    ];
    let archivo = Archivo::entero(NOMBRE_ARCHIVO, &programa.memoria).en("MemoriaTamano(hora.elf)")?;
    let lanzado = lanzar(ctx.grupo()?, NOMBRE_PROCESO, &archivo, &[], entregas)
        .map_err(|f| Falla::con_error(format!("lanzar: {}: {}", f.paso, f.detalle), f.error))?;
    let s = Servicio { cliente: Cliente::nuevo(propio), proceso: lanzado.proceso };
    // Antes de que nada pueda tocar el reloj (la primera corrección espera la
    // ráfaga entera, unos 6 s): observar, y sin servidores que no sean los de aquí.
    // Sin guardar en el RTC en toda la sección: las pruebas no lo escriben.
    let politica =
        Politica { modo: modo::OBSERVAR, predeterminados: false, dhcp: false, guardar_rtc: false, ..Politica::default() };
    s.cliente.fijar_politica(&politica).en("hora: FIJAR_POLITICA")?;
    exigir(s.cliente.politica().en("hora: POLITICA")? == politica, || String::from("la política que quedó no es la que se fijó"))?;
    let mala = Politica { sondeo_minimo: 1, ..politica };
    let rechazada = s.cliente.fijar_politica(&mala);
    exigir(rechazada == Err(Error::ArgumentoInvalido), || format!("un intervalo de 2 s dio {:?} y debía ser ArgumentoInvalido", rechazada))?;
    let estado = s.cliente.estado().en("hora: ESTADO")?;
    detalle.push(format!("{:?}", estado));
    exigir(estado.puede_corregir, || String::from("no recibió el recurso de reloj"))?;
    exigir(estado.escucha_red, || String::from("no está suscrito a los avisos de red"))?;
    exigir(estado.escucha_energia, || String::from("no está suscrito a la energía: no resincronizará al reanudar"))?;
    exigir(estado.saltos == 0 && estado.ajuste_ppb == 0 && s.cliente.servidores().en("hora: SERVIDORES")?.is_empty(), || {
        format!("antes de observar ya había tocado el reloj o quedaron servidores: {:?}", estado)
    })?;
    exigir(!estado.guarda_rtc, || String::from("dice que guarda en el RTC estando observando"))?;
    // La llamada que escribe el RTC, sin el recurso de reloj, se niega. Con él
    // no se llama: el RTC de la máquina no se toca.
    let otro = raiz.derivar(TipoRecurso::Registro).en("RecursoDerivar(Registro)")?;
    let negada = otro.guardar_reloj_pared();
    exigir(negada == Err(Error::SinDerechos), || {
        format!("RelojParedGuardar con un recurso Registro dio {:?} y debía ser SinDerechos", negada)
    })?;
    detalle.push(String::from("RelojParedGuardar sin el recurso de reloj: SinDerechos"));
    *salida = Some(s);
    Ok(dice(
        "lanzó el servicio con su canal, el de red, los recursos de reloj y energía, y lo puso a observar",
        "suscrito a red y energía; guardar en el RTC apagado y negado sin el recurso de reloj",
    ))
}

/// Dos buenos, un mentiroso y cuatro que no sirven, en la misma ronda.
fn seleccion(s: &Servicio, red: &Red, detalle: &mut Vec<String>) -> R {
    let modos = [
        Modo::Hora(3_000 * MS),
        Modo::Hora(3_002 * MS),
        Modo::Hora(9_000 * MS),
        Modo::Kod(b"RATE"),
        Modo::Kod(b"DENY"),
        Modo::SinSincronizar,
        Modo::MarcaAjena,
    ];
    let mut simulados = Vec::new();
    for (k, m) in modos.into_iter().enumerate() {
        let sim = simulado(red, k as u16, m)?;
        s.cliente.agregar("127.0.0.1", sim.puerto, 1).en("hora: AGREGAR")?;
        simulados.push(sim);
    }
    let repetido = s.cliente.agregar("127.0.0.1", PUERTO_BASE, 1);
    exigir(repetido == Err(Error::YaExiste), || format!("agregar dos veces el mismo dio {:?}", repetido))?;
    let antes = pared() - monotonico();
    s.cliente.sincronizar().en("hora: SINCRONIZAR")?;
    let (estado, servidores) = servir_hasta(s, &mut simulados, Duracion::desde_s(14), |e, _| e.actualizaciones >= 1)?;
    detalle.extend(servidores.iter().map(describir));
    let despues = pared() - monotonico();
    let de = |k: usize| {
        let buscado = format!("127.0.0.1:{}", PUERTO_BASE + k as u16);
        servidores.iter().find(|i| i.direccion == buscado).ok_or_else(|| Falla::texto(format!("no aparece {}", buscado)))
    };
    exigir((estado.desfase_ns - 3_001 * MS).abs() < 20 * MS && estado.sincronizado && estado.estrato == 3, || {
        format!("el desfase combinado debía ser 3001 ms con estrato 3: {:?}", estado)
    })?;
    let bueno = |i: &InfoServidor| i.papel == papel_ntp::ELEGIDO || i.papel == papel_ntp::COMBINADO;
    exigir(bueno(de(0)?) && bueno(de(1)?) && de(2)?.papel == papel_ntp::FALSO, || {
        String::from("los dos buenos debían combinarse y el mentiroso quedar como falso")
    })?;
    let lento = de(3)?;
    exigir(lento.rechazo == rechazo::KOD && &lento.kod == b"RATE" && lento.intervalo_s >= 128 && lento.aceptados == 0 && !lento.descartado, || {
        format!("KoD RATE debía espaciar las consultas: {:?}", lento)
    })?;
    exigir(de(4)?.descartado && &de(4)?.kod == b"DENY" && simulados[4].consultas == 1, || {
        format!("KoD DENY debía descartarlo tras una consulta: {} consultas", simulados[4].consultas)
    })?;
    exigir(de(5)?.rechazo == rechazo::SIN_SINCRONIZAR && de(5)?.aceptados == 0, || String::from("aceptó a un servidor sin sincronizar"))?;
    exigir(de(6)?.rechazados >= 1 && de(6)?.aceptados == 0, || String::from("aceptó una respuesta con la marca de origen ajena"))?;
    exigir(estado.saltos == 0 && estado.ajuste_ppb == 0 && (despues - antes).abs() < MS, || {
        format!("observando movió el reloj {} us", (despues - antes) / 1000)
    })?;
    for sim in &simulados {
        s.cliente.quitar("127.0.0.1", sim.puerto).en("hora: QUITAR")?;
    }
    exigir(s.cliente.servidores().en("hora: SERVIDORES")?.is_empty(), || String::from("quedaron servidores tras quitarlos"))?;
    Ok(dice(
        "dio a consultar 2 servidores a +3 s, 1 a +9 s, uno con KoD RATE, uno con DENY, uno sin sincronizar y uno que cambia la marca",
        format!("desfase {} ms, estrato {}, variación {} us, sin tocar el reloj", estado.desfase_ns / MS, estado.estrato, estado.variacion_ns / 1000),
    ))
}

/// Un desfase de 50 ms se corrige cambiando la velocidad, sin saltar; después
/// se deja el reloj como estaba.
fn ajuste(s: &Servicio, red: &Red, reloj: &Recurso, detalle: &mut Vec<String>) -> R {
    let mut politica = s.cliente.politica().en("hora: POLITICA")?;
    // El servidor adelanta 50 ms respecto de la hora de ahora; lo que el
    // servicio corrija no cambia lo que él dice.
    let original = pared() - monotonico();
    let mut simulados = [simulado(red, 7, Modo::Hora(50 * MS))?];
    s.cliente.agregar("127.0.0.1", simulados[0].puerto, 1).en("hora: AGREGAR")?;
    politica.modo = modo::DISCIPLINAR;
    exigir(!politica.guardar_rtc, || String::from("la prueba no puede disciplinar guardando en el RTC"))?;
    let previo = s.cliente.estado().en("hora: ESTADO")?;
    let resultado = (|| -> R {
        s.cliente.fijar_politica(&politica).en("hora: FIJAR_POLITICA")?;
        s.cliente.sincronizar().en("hora: SINCRONIZAR")?;
        let (estado, servidores) = servir_hasta(s, &mut simulados, Duracion::desde_s(14), |e, _| e.ajuste_ppb != 0)?;
        detalle.extend(servidores.iter().map(describir));
        // La página de tiempo recibe la corrección una vez por segundo.
        hilo::dormir(Duracion::desde_ms(2_500));
        let movido = pared() - monotonico() - original;
        exigir(estado.saltos == previo.saltos, || format!("saltó por 50 ms: {:?}", estado))?;
        exigir(estado.ajuste_ppb > 100_000 && estado.ajuste_ppb <= 500_000, || format!("corrección de {} ppb", estado.ajuste_ppb))?;
        exigir(movido > MS / 3 && movido < 10 * MS, || format!("en 2,5 s el reloj avanzó {} us de más", movido / 1000))?;
        Ok(dice(
            "le dio un servidor adelantado 50 ms y lo dejó corregir 2,5 s",
            format!("{} ppb sin saltar; el reloj ganó {} us", estado.ajuste_ppb, movido / 1000),
        ))
    })();
    // Pase lo que pase: observar (quita la corrección) y devolver el reloj.
    politica.modo = modo::OBSERVAR;
    let observar = s.cliente.fijar_politica(&politica).en("hora: volver a observar");
    let parar = reloj.ajustar_reloj_pared(0).en("RelojParedAjustar(0)");
    let devolver = reloj.fijar_hora_pared(monotonico() + original).en("RelojParedFijar (devolver la hora)");
    let resto = pared() - monotonico() - original;
    detalle.push(format!("reloj devuelto: queda a {} us de donde estaba", resto / 1000));
    let texto = resultado?;
    observar?;
    parar?;
    devolver?;
    exigir(resto.abs() < 2 * MS, || format!("el reloj no volvió: quedó a {} us", resto / 1000))?;
    s.cliente.quitar("127.0.0.1", simulados[0].puerto).en("hora: QUITAR")?;
    Ok(texto)
}

fn publico(s: &Servicio, red: &Red, detalle: &mut Vec<String>) -> R {
    let interfaces = red.cliente().interfaces().map_err(|e| Falla::texto(format!("red: INTERFACES: {}", e)))?;
    let salida = interfaces
        .iter()
        .find(|i| i.tipo != tipo_interfaz::BUCLE && i.enlace != 0 && i.puerta != [0; 4]);
    let Some(salida) = salida else {
        return Err(Falla::con_error("ninguna interfaz tiene enlace y puerta de enlace: no hay salida a un servidor público", Error::NoSoportado));
    };
    let mut politica = s.cliente.politica().en("hora: POLITICA")?;
    politica.predeterminados = true;
    politica.dhcp = true;
    s.cliente.fijar_politica(&politica).en("hora: FIJAR_POLITICA")?;
    s.cliente.sincronizar().en("hora: SINCRONIZAR")?;
    let antes = s.cliente.estado().en("hora: ESTADO")?;
    let medido = servir_hasta(s, &mut [], Duracion::desde_s(14), |e, _| e.actualizaciones > antes.actualizaciones);
    let estado = s.cliente.estado().en("hora: ESTADO")?;
    let servidores = s.cliente.servidores().en("hora: SERVIDORES")?;
    detalle.extend(servidores.iter().map(describir));
    if medido.is_err() {
        return Err(Falla::con_error(
            format!(
                "por {} no contestó ningún servidor en 14 s (sin salida a internet, sin DNS o con UDP 123 cerrado); último aviso: «{}»",
                salida.nombre(),
                estado.aviso
            ),
            Error::NoSoportado,
        ));
    }
    exigir(estado.saltos == antes.saltos && estado.ajuste_ppb == 0, || format!("observando tocó el reloj: {:?}", estado))?;
    Ok(dice(
        format!("midió por {} contra los servidores de internet, sin tocar el reloj", salida.nombre()),
        format!("el reloj difiere {} ms (estrato {}, distancia {} ms)", estado.desfase_ns / MS, estado.estrato, estado.distancia_ns / MS),
    ))
}

fn terminar(s: Servicio) -> R {
    let Servicio { cliente, proceso } = s;
    drop(cliente);
    let manija: &nv::Manija = &proceso;
    let visto = manija.esperar(senales::TERMINADO, nv::tiempo::plazo_en(Duracion::desde_s(5))).en("esperar el fin del servicio")?;
    let info = proceso.info_proceso().en("ProcesoInfo(hora)")?;
    exigir(visto & senales::TERMINADO != 0 && info.terminado != 0 && info.codigo_salida == 0, || {
        format!("al cerrar su canal debía terminar con 0: señales {:#x}, código {}", visto, info.codigo_salida)
    })?;
    Ok(dice("cerró el canal de control del servicio", "el servicio terminó con código 0"))
}

pub fn ejecutar(informe: &mut Informe, ctx: &Ctx, inicio: &Inicio, red: Option<&Red>) {
    informe.seccion("sincronización de la hora por red (servicio hora)");
    let Some(red) = red else {
        informe.probar("Lanzar hora", || Err(Falla::con_error("sin el servicio de red no hay con qué probar", Error::NoSoportado)));
        return;
    };
    let mut servicio: Option<Servicio> = None;
    informe.probar_con("Lanzar hora: canales, recursos, política y modo de observación", |detalle| {
        arrancar(ctx, inicio.programas_con_indice(), red, detalle, &mut servicio)
    });
    let Some(s) = servicio else { return };
    informe.probar_con("NTP simulado: selección entre buenos y mentiroso, KoD, sin sincronizar y marca ajena", |detalle| {
        seleccion(&s, red, detalle)
    });
    informe.probar_con("Disciplina: un desfase chico se corrige sin saltar, y se deshace", |detalle| {
        let reloj = ctx.raiz()?.derivar(TipoRecurso::Reloj).en("RecursoDerivar(Reloj)")?;
        ajuste(&s, red, &reloj, detalle)
    });
    informe.probar_con("Servidor público (solo observar)", |detalle| publico(&s, red, detalle));
    informe.probar("Cerrar el servicio", || terminar(s));
}
