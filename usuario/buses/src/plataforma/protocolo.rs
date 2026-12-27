//! El protocolo de la familia `plataforma` y su cliente.
//!
//! La conexión se pide al servicio `buses` (`Cliente::conectar_familia`). Cada
//! petición es una operación (`u32`) y sus datos; la respuesta, un estado (`i32`,
//! 0 o `-(Error)`) y los datos o, si falló, el texto completo del fallo.
//!
//! Una parte se nombra con un número de 32 bits, que vale mientras su aparato
//! siga ahí.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::acpi::Valor;
use controlador::familias::plataforma::*;
use controlador::remoto::{Escritor, Lector};
use controlador::{Causa, Con, Fallo};
use nv::canal::Adjunto;
use nv::tiempo::{Duracion, plazo_en};
use nv::{Canal, Memoria};

use super::ventiladores::Curva;

pub mod operacion {
    pub const LISTAR: u32 = 1;
    pub const LEER: u32 = 2;
    pub const ORDENAR: u32 = 3;
    /// Con un canal adjunto: ahí llegan los avisos.
    pub const SUSCRIBIR: u32 = 4;
    /// La curva de un ventilador, o ninguna.
    pub const CURVA: u32 = 5;
}

/// Las órdenes esperan al aparato; el TPM puede tardar mucho.
const PLAZO: Duracion = Duracion::desde_s(150);
/// Bytes de una petición o de una respuesta como mucho.
pub const MAXIMO: usize = 60 * 1024;

/// Una parte, como la ve quien usa el servicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParteEquipo {
    pub id: u32,
    pub clase: Clase,
    pub nombre: String,
    /// El aparato del que es.
    pub aparato: String,
}

/// Lo que el servicio manda a quien se suscribe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Aviso {
    Aparecio(u32),
    SeFue(u32),
    Parte(u32, Novedad),
    /// Una batería descargándose cruzó un nivel.
    BateriaBaja {
        parte: u32,
        porciento: u8,
        critica: bool,
    },
    /// Algo del servicio que conviene que se vea.
    Fallo(String),
}

// --- Bytes ------------------------------------------------------------------------------------

fn desconocido(que: &str, n: u32) -> Fallo {
    Fallo::protocolo(alloc::format!("{} desconocido en un mensaje de plataforma: {}", que, n))
}

macro_rules! enumeracion {
    ($codigo:ident $de:ident $tipo:ident: $($variante:ident = $n:literal,)*) => {
        pub(crate) fn $codigo(v: $tipo) -> u8 {
            match v {
                $($tipo::$variante => $n,)*
            }
        }

        pub(crate) fn $de(n: u8) -> Result<$tipo, Fallo> {
            match n {
                $($n => Ok($tipo::$variante),)*
                otro => Err(desconocido(stringify!($tipo), u32::from(otro))),
            }
        }
    };
}

enumeracion!(codigo_clase clase_de Clase:
    Bateria = 1, Fuente = 2, Tapa = 3, Boton = 4, Teclas = 5, BrilloPantalla = 6, LuzTeclado = 7, Luces = 8, Sensor = 9,
    Ventilador = 10, Zona = 11, Perfil = 12, LimiteCarga = 13, Vigilante = 14, Tpm = 15, Ipmi = 16, Huella = 17, Acelerador = 18, Interruptor = 19,);
enumeracion!(codigo_estado estado_de EstadoCarga: Desconocido = 0, Cargando = 1, Descargando = 2, Llena = 3, Quieta = 4,);
enumeracion!(codigo_unidad unidad_de UnidadCarga: MiliVatioHora = 0, MiliAmperioHora = 1,);
enumeracion!(codigo_magnitud magnitud_de Magnitud:
    Temperatura = 1, Tension = 2, Corriente = 3, Potencia = 4, Energia = 5, Giro = 6, Porcentaje = 7, Humedad = 8,
    Iluminancia = 9, Proximidad = 10, Aceleracion = 11, VelocidadAngular = 12, CampoMagnetico = 13, Angulo = 14,);
enumeracion!(codigo_perfil perfil_de Perfil:
    BajoConsumo = 1, Fresco = 2, Silencioso = 3, Equilibrado = 4, EquilibradoRendimiento = 5, Rendimiento = 6, Personalizado = 7,);

fn opcion32(e: &mut Escritor, v: Option<u32>) {
    e.logico(v.is_some()).u32(v.unwrap_or(0));
}

fn leer_opcion32(l: &mut Lector<'_>) -> Result<Option<u32>, Fallo> {
    let hay = l.logico()?;
    let v = l.u32()?;
    Ok(hay.then_some(v))
}

fn opcion8(e: &mut Escritor, v: Option<u8>) {
    e.logico(v.is_some()).u8(v.unwrap_or(0));
}

fn leer_opcion8(l: &mut Lector<'_>) -> Result<Option<u8>, Fallo> {
    let hay = l.logico()?;
    let v = l.u8()?;
    Ok(hay.then_some(v))
}

fn opcion_i32(e: &mut Escritor, v: Option<i32>) {
    opcion32(e, v.map(|n| n as u32));
}

fn leer_opcion_i32(l: &mut Lector<'_>) -> Result<Option<i32>, Fallo> {
    Ok(leer_opcion32(l)?.map(|n| n as i32))
}

fn opcion_i64(e: &mut Escritor, v: Option<i64>) {
    e.logico(v.is_some()).u64(v.unwrap_or(0) as u64);
}

fn leer_opcion_i64(l: &mut Lector<'_>) -> Result<Option<i64>, Fallo> {
    let hay = l.logico()?;
    let v = l.u64()?;
    Ok(hay.then_some(v as i64))
}

/// Cuántos elementos siguen: nunca más de los que caben en un mensaje.
fn cuenta(l: &mut Lector<'_>) -> Result<usize, Fallo> {
    let n = l.u32()? as usize;
    if n > MAXIMO {
        return Err(Fallo::protocolo("una lista de plataforma más larga que su mensaje"));
    }
    Ok(n)
}

fn textos(e: &mut Escritor, v: &[String]) {
    e.u32(v.len() as u32);
    for t in v {
        e.texto(t);
    }
}

fn leer_textos(l: &mut Lector<'_>) -> Result<Vec<String>, Fallo> {
    (0..cuenta(l)?).map(|_| l.texto()).collect()
}

fn estado_zona(e: &mut Escritor, z: &EstadoZona) {
    e.u8(z.efecto).crudo(&z.color).u8(z.brillo).u8(z.velocidad);
}

fn leer_estado_zona(l: &mut Lector<'_>) -> Result<EstadoZona, Fallo> {
    let efecto = l.u8()?;
    let color = [l.u8()?, l.u8()?, l.u8()?];
    Ok(EstadoZona { efecto, color, brillo: l.u8()?, velocidad: l.u8()? })
}

pub(crate) fn escribir_lectura(e: &mut Escritor, lectura: &Lectura) {
    match lectura {
        Lectura::Nada => {
            e.u8(0);
        }
        Lectura::Bateria(b) => {
            e.u8(1).logico(b.presente).u8(codigo_estado(b.estado)).logico(b.critica).u8(codigo_unidad(b.unidad));
            for v in [b.diseno, b.llena, b.restante, b.tasa, b.tension_mv, b.tension_diseno_mv, b.aviso, b.bajo, b.ciclos] {
                opcion32(e, v);
            }
            opcion_i32(e, b.temperatura_mc);
            e.texto(&b.fabricante).texto(&b.modelo).texto(&b.serie).texto(&b.quimica);
        }
        Lectura::Fuente(c) => {
            e.u8(2).logico(*c);
        }
        Lectura::Tapa(a) => {
            e.u8(3).logico(*a);
        }
        Lectura::Brillo(b) => {
            e.u8(4).u32(b.actual).u32(b.niveles.len() as u32);
            for n in &b.niveles {
                e.u32(*n);
            }
            opcion32(e, b.con_corriente);
            opcion32(e, b.con_bateria);
        }
        Lectura::Luces(x) => {
            e.u8(5);
            textos(e, &x.zonas);
            textos(e, &x.efectos);
            e.u32(x.estado.len() as u32);
            for z in &x.estado {
                estado_zona(e, z);
            }
        }
        Lectura::Sensor(s) => {
            e.u8(6).u8(codigo_magnitud(s.magnitud));
            for v in [s.valor, s.minimo, s.maximo, s.critico] {
                opcion_i64(e, v);
            }
            e.logico(s.alarma);
        }
        Lectura::Vector(v) => {
            e.u8(7).u8(codigo_magnitud(v.magnitud));
            for x in v.ejes {
                e.u64(x as u64);
            }
        }
        Lectura::Ventilador(v) => {
            e.u8(8);
            opcion32(e, v.rpm);
            opcion8(e, v.porciento);
            e.logico(v.encendido).logico(v.manual).bytes(&v.niveles);
        }
        Lectura::Zona(z) => {
            e.u8(9);
            for v in [z.temperatura_mc, z.critica_mc, z.caliente_mc, z.pasiva_mc] {
                opcion_i32(e, v);
            }
            e.u32(z.periodo_ms).u32(z.activas.len() as u32);
            for n in &z.activas {
                e.u32(n.temperatura_mc as u32);
                textos(e, &n.ventiladores);
            }
        }
        Lectura::Perfiles(p) => {
            e.u8(10).u8(codigo_perfil(p.actual)).u32(p.disponibles.len() as u32);
            for x in &p.disponibles {
                e.u8(codigo_perfil(*x));
            }
        }
        Lectura::LimiteCarga(x) => {
            e.u8(11);
            opcion8(e, x.inicio);
            opcion8(e, x.fin);
            e.bytes(&x.finales);
        }
        Lectura::Vigilante(v) => {
            e.u8(12).logico(v.activo).u32(v.plazo_s);
            opcion32(e, v.queda_s);
            e.u32(v.minimo_s).u32(v.maximo_s).logico(v.reinicio_el);
        }
        Lectura::Tpm(t) => {
            e.u8(13).logico(t.version == VersionTpm::V20).texto(&t.interfaz).u32(t.fabricante).u64(t.firmware);
        }
        Lectura::Ipmi(i) => {
            e.u8(14).u8(i.version).u32(i.fabricante).u16(i.producto);
        }
        Lectura::Huella(h) => {
            e.u8(15).texto(&h.nombre).u16(h.guardadas).u16(h.capacidad).logico(h.ocupado);
        }
        Lectura::Acelerador(a) => {
            e.u8(16).texto(&a.nombre).texto(&a.arquitectura).texto(&a.firmware);
            e.u64(a.memoria_total).u64(a.memoria_libre).u32(a.contextos_maximos).u32(a.colas_por_contexto);
        }
        Lectura::Interruptor(si) => {
            e.u8(17).logico(*si);
        }
    }
}

pub(crate) fn leer_lectura(l: &mut Lector<'_>) -> Result<Lectura, Fallo> {
    Ok(match l.u8()? {
        0 => Lectura::Nada,
        1 => Lectura::Bateria(Bateria {
            presente: l.logico()?,
            estado: estado_de(l.u8()?)?,
            critica: l.logico()?,
            unidad: unidad_de(l.u8()?)?,
            diseno: leer_opcion32(l)?,
            llena: leer_opcion32(l)?,
            restante: leer_opcion32(l)?,
            tasa: leer_opcion32(l)?,
            tension_mv: leer_opcion32(l)?,
            tension_diseno_mv: leer_opcion32(l)?,
            aviso: leer_opcion32(l)?,
            bajo: leer_opcion32(l)?,
            ciclos: leer_opcion32(l)?,
            temperatura_mc: leer_opcion_i32(l)?,
            fabricante: l.texto()?,
            modelo: l.texto()?,
            serie: l.texto()?,
            quimica: l.texto()?,
        }),
        2 => Lectura::Fuente(l.logico()?),
        3 => Lectura::Tapa(l.logico()?),
        4 => {
            let actual = l.u32()?;
            let niveles = (0..cuenta(l)?).map(|_| l.u32()).collect::<Result<_, _>>()?;
            Lectura::Brillo(Brillo { actual, niveles, con_corriente: leer_opcion32(l)?, con_bateria: leer_opcion32(l)? })
        }
        5 => {
            let zonas = leer_textos(l)?;
            let efectos = leer_textos(l)?;
            let estado = (0..cuenta(l)?).map(|_| leer_estado_zona(l)).collect::<Result<_, _>>()?;
            Lectura::Luces(Luces { zonas, efectos, estado })
        }
        6 => Lectura::Sensor(Sensor {
            magnitud: magnitud_de(l.u8()?)?,
            valor: leer_opcion_i64(l)?,
            minimo: leer_opcion_i64(l)?,
            maximo: leer_opcion_i64(l)?,
            critico: leer_opcion_i64(l)?,
            alarma: l.logico()?,
        }),
        7 => Lectura::Vector(Vector { magnitud: magnitud_de(l.u8()?)?, ejes: [l.u64()? as i64, l.u64()? as i64, l.u64()? as i64] }),
        8 => Lectura::Ventilador(Ventilador {
            rpm: leer_opcion32(l)?,
            porciento: leer_opcion8(l)?,
            encendido: l.logico()?,
            manual: l.logico()?,
            niveles: l.bytes()?.to_vec(),
        }),
        9 => {
            let temperatura_mc = leer_opcion_i32(l)?;
            let critica_mc = leer_opcion_i32(l)?;
            let caliente_mc = leer_opcion_i32(l)?;
            let pasiva_mc = leer_opcion_i32(l)?;
            let periodo_ms = l.u32()?;
            let activas = (0..cuenta(l)?)
                .map(|_| Ok(NivelActivo { temperatura_mc: l.u32()? as i32, ventiladores: leer_textos(l)? }))
                .collect::<Result<_, Fallo>>()?;
            Lectura::Zona(Zona { temperatura_mc, critica_mc, caliente_mc, pasiva_mc, activas, periodo_ms })
        }
        10 => {
            let actual = perfil_de(l.u8()?)?;
            let disponibles = (0..cuenta(l)?).map(|_| perfil_de(l.u8()?)).collect::<Result<_, _>>()?;
            Lectura::Perfiles(Perfiles { disponibles, actual })
        }
        11 => Lectura::LimiteCarga(LimiteCarga { inicio: leer_opcion8(l)?, fin: leer_opcion8(l)?, finales: l.bytes()?.to_vec() }),
        12 => Lectura::Vigilante(Vigilante {
            activo: l.logico()?,
            plazo_s: l.u32()?,
            queda_s: leer_opcion32(l)?,
            minimo_s: l.u32()?,
            maximo_s: l.u32()?,
            reinicio_el: l.logico()?,
        }),
        13 => Lectura::Tpm(InfoTpm {
            version: if l.logico()? { VersionTpm::V20 } else { VersionTpm::V12 },
            interfaz: l.texto()?,
            fabricante: l.u32()?,
            firmware: l.u64()?,
        }),
        14 => Lectura::Ipmi(InfoIpmi { version: l.u8()?, fabricante: l.u32()?, producto: l.u16()? }),
        15 => Lectura::Huella(InfoHuella { nombre: l.texto()?, guardadas: l.u16()?, capacidad: l.u16()?, ocupado: l.logico()? }),
        16 => Lectura::Acelerador(InfoAcelerador {
            nombre: l.texto()?,
            arquitectura: l.texto()?,
            firmware: l.texto()?,
            memoria_total: l.u64()?,
            memoria_libre: l.u64()?,
            contextos_maximos: l.u32()?,
            colas_por_contexto: l.u32()?,
        }),
        17 => Lectura::Interruptor(l.logico()?),
        n => return Err(desconocido("lectura", u32::from(n))),
    })
}

pub(crate) fn escribir_orden(e: &mut Escritor, orden: &Orden) {
    match orden {
        Orden::Interruptor(si) => {
            e.u8(12).logico(*si);
        }
        Orden::Soltado(en_uso) => {
            e.u8(13).u32(en_uso.len() as u32);
            for t in en_uso {
                e.texto(t);
            }
        }
        Orden::Brillo(v) => {
            e.u8(1).u32(*v);
        }
        Orden::Luces(o) => {
            e.u8(2);
            opcion8(e, o.zona);
            estado_zona(e, &o.estado);
        }
        Orden::Ventilador(m) => {
            e.u8(3);
            opcion8(e, match m {
                Mando::Firmware => None,
                Mando::Fijo(p) => Some(*p),
            });
        }
        Orden::Perfil(p) => {
            e.u8(4).u8(codigo_perfil(*p));
        }
        Orden::LimiteCarga { inicio, fin } => {
            e.u8(5);
            opcion8(e, *inicio);
            opcion8(e, *fin);
        }
        Orden::AvisoBateria(v) => {
            e.u8(6).u32(*v);
        }
        Orden::Vigilante(o) => {
            e.u8(7);
            match o {
                OrdenVigilante::Armar(s) => e.u8(1).u32(*s),
                OrdenVigilante::Latir => e.u8(2).u32(0),
                OrdenVigilante::Parar => e.u8(3).u32(0),
            };
        }
        Orden::Tpm(b) => {
            e.u8(8).bytes(b);
        }
        Orden::Ipmi { funcion, orden, datos } => {
            e.u8(9).u8(*funcion).u8(*orden).bytes(datos);
        }
        Orden::Huella(o) => {
            e.u8(10);
            match o {
                OrdenHuella::Listar => {
                    e.u8(1);
                }
                OrdenHuella::Inscribir { nombre } => {
                    e.u8(2).texto(nombre);
                }
                OrdenHuella::Verificar { id } => {
                    e.u8(3).u32(*id);
                }
                OrdenHuella::Identificar => {
                    e.u8(4);
                }
                OrdenHuella::Cancelar => {
                    e.u8(5);
                }
                OrdenHuella::Borrar { id } => {
                    e.u8(6).u32(*id);
                }
                OrdenHuella::BorrarTodas => {
                    e.u8(7);
                }
                OrdenHuella::Exportar { id } => {
                    e.u8(8).u32(*id);
                }
                OrdenHuella::Importar { nombre, datos } => {
                    e.u8(9).texto(nombre).bytes(datos);
                }
            }
        }
        Orden::Acelerador(o) => {
            e.u8(11);
            match *o {
                OrdenAcelerador::CrearContexto => {
                    e.u8(1);
                }
                OrdenAcelerador::DestruirContexto { contexto } => {
                    e.u8(2).u32(contexto);
                }
                OrdenAcelerador::Reservar { contexto, bytes } => {
                    e.u8(3).u32(contexto).u64(bytes);
                }
                OrdenAcelerador::ReservarEn { contexto, bytes, zona } => {
                    e.u8(9).u32(contexto).u64(bytes).u8(match zona {
                        ZonaAcelerador::General => 0,
                        ZonaAcelerador::Baja => 1,
                        ZonaAcelerador::Alta => 2,
                        ZonaAcelerador::Programa => 3,
                    });
                }
                OrdenAcelerador::Liberar { contexto, bufer } => {
                    e.u8(4).u32(contexto).u32(bufer);
                }
                OrdenAcelerador::CrearCola { contexto, prioridad } => {
                    e.u8(5).u32(contexto).u8(prioridad);
                }
                OrdenAcelerador::DestruirCola { contexto, cola } => {
                    e.u8(6).u32(contexto).u32(cola);
                }
                OrdenAcelerador::Enviar { contexto, cola, bufer, desplazamiento, largo } => {
                    e.u8(7).u32(contexto).u32(cola).u32(bufer).u64(desplazamiento).u64(largo);
                }
                OrdenAcelerador::Cancelar { contexto, cola } => {
                    e.u8(8).u32(contexto).u32(cola);
                }
                OrdenAcelerador::CrearContextoColumnas { columnas } => {
                    e.u8(10).u32(columnas);
                }
                OrdenAcelerador::ConfigurarUnidad { contexto, unidad, configuracion, funcion } => {
                    e.u8(11).u32(contexto).u32(unidad).u64(configuracion).u8(funcion);
                }
                OrdenAcelerador::Ejecutar { contexto, cola, unidad, instrucciones, bytes, argumentos, palabras } => {
                    e.u8(12).u32(contexto).u32(cola).u32(unidad).u64(instrucciones).u32(bytes).u32(argumentos).u32(palabras);
                }
            }
        }
    }
}

pub(crate) fn leer_orden(l: &mut Lector<'_>) -> Result<Orden, Fallo> {
    Ok(match l.u8()? {
        1 => Orden::Brillo(l.u32()?),
        2 => Orden::Luces(OrdenLuces { zona: leer_opcion8(l)?, estado: leer_estado_zona(l)? }),
        3 => Orden::Ventilador(match leer_opcion8(l)? {
            Some(p) => Mando::Fijo(p.min(100)),
            None => Mando::Firmware,
        }),
        4 => Orden::Perfil(perfil_de(l.u8()?)?),
        5 => Orden::LimiteCarga { inicio: leer_opcion8(l)?, fin: leer_opcion8(l)? },
        6 => Orden::AvisoBateria(l.u32()?),
        7 => Orden::Vigilante(match (l.u8()?, l.u32()?) {
            (1, s) => OrdenVigilante::Armar(s),
            (2, _) => OrdenVigilante::Latir,
            (3, _) => OrdenVigilante::Parar,
            (n, _) => return Err(desconocido("orden del vigilante", u32::from(n))),
        }),
        8 => Orden::Tpm(l.bytes()?.to_vec()),
        9 => Orden::Ipmi { funcion: l.u8()?, orden: l.u8()?, datos: l.bytes()?.to_vec() },
        10 => Orden::Huella(match l.u8()? {
            1 => OrdenHuella::Listar,
            2 => OrdenHuella::Inscribir { nombre: l.texto()? },
            3 => OrdenHuella::Verificar { id: l.u32()? },
            4 => OrdenHuella::Identificar,
            5 => OrdenHuella::Cancelar,
            6 => OrdenHuella::Borrar { id: l.u32()? },
            7 => OrdenHuella::BorrarTodas,
            8 => OrdenHuella::Exportar { id: l.u32()? },
            9 => OrdenHuella::Importar { nombre: l.texto()?, datos: l.bytes()?.to_vec() },
            n => return Err(desconocido("orden de huella", u32::from(n))),
        }),
        11 => Orden::Acelerador(match l.u8()? {
            1 => OrdenAcelerador::CrearContexto,
            2 => OrdenAcelerador::DestruirContexto { contexto: l.u32()? },
            3 => OrdenAcelerador::Reservar { contexto: l.u32()?, bytes: l.u64()? },
            4 => OrdenAcelerador::Liberar { contexto: l.u32()?, bufer: l.u32()? },
            5 => OrdenAcelerador::CrearCola { contexto: l.u32()?, prioridad: l.u8()? },
            6 => OrdenAcelerador::DestruirCola { contexto: l.u32()?, cola: l.u32()? },
            7 => OrdenAcelerador::Enviar {
                contexto: l.u32()?,
                cola: l.u32()?,
                bufer: l.u32()?,
                desplazamiento: l.u64()?,
                largo: l.u64()?,
            },
            8 => OrdenAcelerador::Cancelar { contexto: l.u32()?, cola: l.u32()? },
            9 => OrdenAcelerador::ReservarEn {
                contexto: l.u32()?,
                bytes: l.u64()?,
                zona: match l.u8()? {
                    0 => ZonaAcelerador::General,
                    1 => ZonaAcelerador::Baja,
                    2 => ZonaAcelerador::Alta,
                    3 => ZonaAcelerador::Programa,
                    n => return Err(desconocido("zona de memoria", u32::from(n))),
                },
            },
            10 => OrdenAcelerador::CrearContextoColumnas { columnas: l.u32()? },
            11 => OrdenAcelerador::ConfigurarUnidad {
                contexto: l.u32()?,
                unidad: l.u32()?,
                configuracion: l.u64()?,
                funcion: l.u8()?,
            },
            12 => OrdenAcelerador::Ejecutar {
                contexto: l.u32()?,
                cola: l.u32()?,
                unidad: l.u32()?,
                instrucciones: l.u64()?,
                bytes: l.u32()?,
                argumentos: l.u32()?,
                palabras: l.u32()?,
            },
            n => return Err(desconocido("orden del acelerador", u32::from(n))),
        }),
        12 => Orden::Interruptor(l.logico()?),
        13 => Orden::Soltado(leer_textos(l)?),
        n => return Err(desconocido("orden", u32::from(n))),
    })
}

/// La respuesta a una orden; el búfer de memoria va aparte, como manija.
pub(crate) fn escribir_respuesta(e: &mut Escritor, respuesta: Respuesta) -> Option<Memoria> {
    match respuesta {
        Respuesta::Hecho => {
            e.u8(0);
        }
        Respuesta::Bytes(b) => {
            e.u8(1).bytes(&b);
        }
        Respuesta::Id(n) => {
            e.u8(2).u32(n);
        }
        Respuesta::Secuencia(n) => {
            e.u8(3).u64(n);
        }
        Respuesta::Plantillas(p) => {
            e.u8(4).u32(p.len() as u32);
            for x in p {
                e.u32(x.id).texto(&x.nombre);
            }
        }
        Respuesta::Memoria { bufer, direccion, memoria } => {
            e.u8(5).u32(bufer).u64(direccion);
            return Some(memoria);
        }
    }
    None
}

fn leer_respuesta(l: &mut Lector<'_>, memoria: Option<Memoria>) -> Result<Respuesta, Fallo> {
    Ok(match l.u8()? {
        0 => Respuesta::Hecho,
        1 => Respuesta::Bytes(l.bytes()?.to_vec()),
        2 => Respuesta::Id(l.u32()?),
        3 => Respuesta::Secuencia(l.u64()?),
        4 => Respuesta::Plantillas(
            (0..cuenta(l)?).map(|_| Ok(Plantilla { id: l.u32()?, nombre: l.texto()? })).collect::<Result<_, Fallo>>()?,
        ),
        5 => {
            let (bufer, direccion) = (l.u32()?, l.u64()?);
            let memoria = memoria.ok_or_else(|| Fallo::protocolo("la respuesta no trajo la memoria que dice"))?;
            Respuesta::Memoria { bufer, direccion, memoria }
        }
        n => return Err(desconocido("respuesta", u32::from(n))),
    })
}

fn escribir_novedad(e: &mut Escritor, n: &Novedad) {
    match n {
        Novedad::Cambio => {
            e.u8(0);
        }
        Novedad::Tapa { abierta } => {
            e.u8(1).logico(*abierta);
        }
        Novedad::Boton { boton, pulsado } => {
            let (tipo, codigo) = match boton {
                Boton::Encendido => (1, 0),
                Boton::Reposo => (2, 0),
                Boton::Inicio => (3, 0),
                Boton::SubirVolumen => (4, 0),
                Boton::BajarVolumen => (5, 0),
                Boton::BloqueoRotacion => (6, 0),
                Boton::Otro(c) => (7, *c),
            };
            e.u8(2).u8(tipo).u32(codigo).logico(*pulsado);
        }
        Novedad::Tecla(t) => {
            let (tipo, codigo) = match t {
                Tecla::Silencio => (1, 0),
                Tecla::SubirVolumen => (2, 0),
                Tecla::BajarVolumen => (3, 0),
                Tecla::SilencioMicrofono => (4, 0),
                Tecla::Camara => (5, 0),
                Tecla::ModoAvion => (6, 0),
                Tecla::PanelTactil => (7, 0),
                Tecla::LuzTeclado => (8, 0),
                Tecla::Perfil => (9, 0),
                Tecla::Buscar => (10, 0),
                Tecla::Ajustes => (11, 0),
                Tecla::CambiarPantalla => (12, 0),
                Tecla::Bloquear => (13, 0),
                Tecla::Suspender => (14, 0),
                Tecla::ModoTableta(si) => (15, u32::from(*si)),
                Tecla::Otra(c) => (16, *c),
            };
            e.u8(3).u8(tipo).u32(codigo);
        }
        Novedad::SubirBrillo => {
            e.u8(4);
        }
        Novedad::BajarBrillo => {
            e.u8(5);
        }
        Novedad::CiclarBrillo => {
            e.u8(6);
        }
        Novedad::BrilloMinimo => {
            e.u8(7);
        }
        Novedad::ApagarPantalla => {
            e.u8(8);
        }
        Novedad::Huella(h) => {
            e.u8(9);
            match h {
                SucesoHuella::PonerDedo => {
                    e.u8(1);
                }
                SucesoHuella::QuitarDedo => {
                    e.u8(2);
                }
                SucesoHuella::Progreso { hechas, total } => {
                    e.u8(3).u8(*hechas).u8(*total);
                }
                SucesoHuella::Inscrita { id } => {
                    e.u8(4).u32(*id);
                }
                SucesoHuella::Coincide { id } => {
                    e.u8(5).u32(*id);
                }
                SucesoHuella::NoCoincide => {
                    e.u8(6);
                }
                SucesoHuella::Repetir(t) => {
                    e.u8(7).texto(t);
                }
                SucesoHuella::Fallo(t) => {
                    e.u8(8).texto(t);
                }
            }
        }
        Novedad::Acelerador(a) => {
            e.u8(10).u32(a.contexto).u32(a.cola).u64(a.secuencia).logico(a.error.is_some()).texto(a.error.as_deref().unwrap_or(""));
        }
        Novedad::Fallo(t) => {
            e.u8(11).texto(t);
        }
        Novedad::PideSoltar(que) => {
            let (cual, integrada) = match que {
                Soltar::Base => (0, false),
                Soltar::Grafica { integrada } => (1, *integrada),
                Soltar::Imagen { integrada } => (2, *integrada),
            };
            e.u8(12).u8(cual).logico(integrada);
        }
    }
}

fn leer_novedad(l: &mut Lector<'_>) -> Result<Novedad, Fallo> {
    Ok(match l.u8()? {
        0 => Novedad::Cambio,
        1 => Novedad::Tapa { abierta: l.logico()? },
        2 => {
            let (tipo, codigo) = (l.u8()?, l.u32()?);
            let boton = match tipo {
                1 => Boton::Encendido,
                2 => Boton::Reposo,
                3 => Boton::Inicio,
                4 => Boton::SubirVolumen,
                5 => Boton::BajarVolumen,
                6 => Boton::BloqueoRotacion,
                _ => Boton::Otro(codigo),
            };
            Novedad::Boton { boton, pulsado: l.logico()? }
        }
        3 => {
            let (tipo, codigo) = (l.u8()?, l.u32()?);
            Novedad::Tecla(match tipo {
                1 => Tecla::Silencio,
                2 => Tecla::SubirVolumen,
                3 => Tecla::BajarVolumen,
                4 => Tecla::SilencioMicrofono,
                5 => Tecla::Camara,
                6 => Tecla::ModoAvion,
                7 => Tecla::PanelTactil,
                8 => Tecla::LuzTeclado,
                9 => Tecla::Perfil,
                10 => Tecla::Buscar,
                11 => Tecla::Ajustes,
                12 => Tecla::CambiarPantalla,
                13 => Tecla::Bloquear,
                14 => Tecla::Suspender,
                15 => Tecla::ModoTableta(codigo != 0),
                _ => Tecla::Otra(codigo),
            })
        }
        4 => Novedad::SubirBrillo,
        5 => Novedad::BajarBrillo,
        6 => Novedad::CiclarBrillo,
        7 => Novedad::BrilloMinimo,
        8 => Novedad::ApagarPantalla,
        9 => Novedad::Huella(match l.u8()? {
            1 => SucesoHuella::PonerDedo,
            2 => SucesoHuella::QuitarDedo,
            3 => SucesoHuella::Progreso { hechas: l.u8()?, total: l.u8()? },
            4 => SucesoHuella::Inscrita { id: l.u32()? },
            5 => SucesoHuella::Coincide { id: l.u32()? },
            6 => SucesoHuella::NoCoincide,
            7 => SucesoHuella::Repetir(l.texto()?),
            8 => SucesoHuella::Fallo(l.texto()?),
            n => return Err(desconocido("suceso de huella", u32::from(n))),
        }),
        10 => {
            let (contexto, cola, secuencia) = (l.u32()?, l.u32()?, l.u64()?);
            let (fallo, texto) = (l.logico()?, l.texto()?);
            Novedad::Acelerador(SucesoAcelerador { contexto, cola, secuencia, error: fallo.then_some(texto) })
        }
        11 => Novedad::Fallo(l.texto()?),
        12 => {
            let (cual, integrada) = (l.u8()?, l.logico()?);
            Novedad::PideSoltar(match cual {
                0 => Soltar::Base,
                1 => Soltar::Grafica { integrada },
                2 => Soltar::Imagen { integrada },
                n => return Err(desconocido("cosa que soltar", u32::from(n))),
            })
        }
        n => return Err(desconocido("novedad", u32::from(n))),
    })
}

pub(crate) fn armar_aviso(aviso: &Aviso) -> Vec<u8> {
    let mut e = Escritor::nuevo();
    match aviso {
        Aviso::Aparecio(p) => {
            e.u8(1).u32(*p);
        }
        Aviso::SeFue(p) => {
            e.u8(2).u32(*p);
        }
        Aviso::Parte(p, n) => {
            e.u8(3).u32(*p);
            escribir_novedad(&mut e, n);
        }
        Aviso::BateriaBaja { parte, porciento, critica } => {
            e.u8(4).u32(*parte).u8(*porciento).logico(*critica);
        }
        Aviso::Fallo(t) => {
            e.u8(5).texto(t);
        }
    }
    e.terminar()
}

/// Lo que llegó por el canal de una suscripción.
pub fn leer_aviso(datos: &[u8]) -> Result<Aviso, Fallo> {
    let mut l = Lector::nuevo(datos);
    Ok(match l.u8()? {
        1 => Aviso::Aparecio(l.u32()?),
        2 => Aviso::SeFue(l.u32()?),
        3 => Aviso::Parte(l.u32()?, leer_novedad(&mut l)?),
        4 => Aviso::BateriaBaja { parte: l.u32()?, porciento: l.u8()?, critica: l.logico()? },
        5 => Aviso::Fallo(l.texto()?),
        n => return Err(desconocido("aviso", u32::from(n))),
    })
}

pub(crate) fn escribir_partes(e: &mut Escritor, partes: &[ParteEquipo]) {
    e.u32(partes.len() as u32);
    for p in partes {
        e.u32(p.id).u8(codigo_clase(p.clase)).texto(&p.nombre).texto(&p.aparato);
    }
}

// --- Cliente ----------------------------------------------------------------------------------

/// Una conexión con la familia.
pub struct Cliente {
    canal: Canal,
}

impl Cliente {
    /// Con el canal que dio `buses::Cliente::conectar_familia("plataforma")`.
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal }
    }

    fn pedir(&self, peticion: &[u8], adjuntas: &[Adjunto<'_>]) -> Result<(Vec<u8>, Option<Memoria>), Fallo> {
        let mut m = self.canal.llamar_con_manijas(peticion, adjuntas, plazo_en(PLAZO)).con("plataforma: CanalLlamar")?;
        let Some((estado, resto)) = m.datos.split_first_chunk::<4>() else {
            return Err(Fallo::protocolo("plataforma: respuesta sin estado"));
        };
        if let Err(e) = nv::interfaz::resultado(i64::from(i32::from_le_bytes(*estado))) {
            let causa = if e == nv::Error::NoSoportado { Causa::NoSoportado } else { Causa::Sistema(e) };
            return Err(Fallo::nuevo(causa, String::from_utf8_lossy(resto).into_owned()));
        }
        let memoria = m.manijas.pop().map(|x| Memoria::desde_manija(x.manija));
        Ok((resto.to_vec(), memoria))
    }

    fn peticion(operacion: u32) -> Escritor {
        let mut e = Escritor::nuevo();
        e.u32(operacion);
        e
    }

    pub fn listar(&self) -> Result<Vec<ParteEquipo>, Fallo> {
        let (b, _) = self.pedir(&Self::peticion(operacion::LISTAR).terminar(), &[])?;
        let mut l = Lector::nuevo(&b);
        (0..cuenta(&mut l)?)
            .map(|_| Ok(ParteEquipo { id: l.u32()?, clase: clase_de(l.u8()?)?, nombre: l.texto()?, aparato: l.texto()? }))
            .collect()
    }

    pub fn leer(&self, parte: u32) -> Result<Lectura, Fallo> {
        let mut e = Self::peticion(operacion::LEER);
        e.u32(parte);
        let (b, _) = self.pedir(&e.terminar(), &[])?;
        leer_lectura(&mut Lector::nuevo(&b))
    }

    pub fn ordenar(&self, parte: u32, orden: &Orden) -> Result<Respuesta, Fallo> {
        let mut e = Self::peticion(operacion::ORDENAR);
        e.u32(parte);
        escribir_orden(&mut e, orden);
        let (b, memoria) = self.pedir(&e.terminar(), &[])?;
        leer_respuesta(&mut Lector::nuevo(&b), memoria)
    }

    /// El canal por el que llegan los avisos; se leen con `leer_aviso`.
    pub fn suscribir(&self) -> Result<Canal, Fallo> {
        let (nuestro, suyo) = Canal::crear().con("CanalCrear")?;
        self.pedir(&Self::peticion(operacion::SUSCRIBIR).terminar(), &[Adjunto::igual(&suyo)])?;
        Ok(nuestro)
    }

    /// Pone la curva de un ventilador, o la quita y vuelve al firmware.
    pub fn curva(&self, ventilador: u32, curva: Option<&Curva>) -> Result<(), Fallo> {
        let mut e = Self::peticion(operacion::CURVA);
        e.u32(ventilador).logico(curva.is_some());
        if let Some(c) = curva {
            e.u32(c.sensor).u32(c.puntos.len() as u32);
            for (t, p) in &c.puntos {
                e.u32(*t as u32).u8(*p);
            }
        }
        self.pedir(&e.terminar(), &[]).map(|_| ())
    }
}

/// Los argumentos enteros de un método, serializados como los pide el núcleo
/// (`valor_acpi`): para el rescate, que no puede reservar memoria al fallar.
pub(crate) fn argumentos_acpi(valores: &[Valor]) -> Option<Vec<u8>> {
    let mut e = Escritor::nuevo();
    e.u32(valores.len() as u32);
    for v in valores {
        match v {
            Valor::Entero(n) => e.u32(1).u64(*n),
            _ => return None,
        };
    }
    Some(e.terminar())
}
