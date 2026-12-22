//! Pruebas en la máquina real, a pedido del servicio (`PROBAR`): cada
//! operación por la gráfica contra la misma por el procesador, píxel a píxel
//! (búfer entero, relleno entre líneas incluido), valores conocidos del camino
//! por procesador y la velocidad de cada motor.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;

use super::{
    Aceleracion, Anillos, Composicion, ConversionNv12, Equipo, Filtro, Giro, Imagen, Matriz, Nv12, Operacion, Orientacion, Preferencia,
    Rect, pixel,
};
use crate::interfaz::{Bufer, Clase, Falla, FormatoPixel, MemoriaVideo, R, Valla};

const PLAZO_US: u64 = 1_000_000;

use FormatoPixel::{Argb8888, Xrgb2101010, Xrgb8888};

/// Un búfer de la prueba con sus medidas.
struct Lienzo {
    bufer: Box<dyn Bufer>,
    ancho: u32,
    alto: u32,
    paso: u32,
    formato: FormatoPixel,
}

impl Lienzo {
    /// En `clase` o, si no hay, en la otra, lleno de un patrón de `semilla`.
    fn nuevo(mem: &dyn MemoriaVideo, clase: Clase, ancho: u32, alto: u32, formato: FormatoPixel, semilla: u32) -> R<Lienzo> {
        let paso = (ancho * 4).next_multiple_of(256);
        let largo = paso as usize * alto as usize;
        let otra = if clase == Clase::Video { Clase::Sistema } else { Clase::Video };
        let bufer = mem.reservar(clase, largo, 4096).or_else(|_| mem.reservar(otra, largo, 4096))?;
        let lienzo = Lienzo {
            bufer,
            ancho,
            alto,
            paso,
            formato,
        };
        lienzo.patron(semilla);
        mem.vaciar_hdp();
        Ok(lienzo)
    }

    /// Palabras de un xorshift: el mismo contenido para la misma semilla. En
    /// ARGB quedan premultiplicadas.
    fn patron(&self, semilla: u32) {
        let mut x = semilla.wrapping_mul(0x9e37_79b9) | 1;
        let a = self.bufer.puntero().cast::<u32>();
        for i in 0..self.paso as usize / 4 * self.alto as usize {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let v = if self.formato == Argb8888 {
                let alfa = x >> 24;
                let canal = |d: u32| (x >> d & 0xff) * alfa / 255;
                alfa << 24 | canal(16) << 16 | canal(8) << 8 | canal(0)
            } else {
                x
            };
            // SAFETY: `i` recorre exactamente las palabras del búfer.
            unsafe { a.add(i).write_volatile(v) };
        }
    }

    fn imagen(&self) -> R<Imagen<'_>> {
        Imagen::nueva(&*self.bufer, 0, self.ancho, self.alto, self.paso, self.formato)
    }

    fn leer(&self, mem: &dyn MemoriaVideo) -> Vec<u32> {
        mem.vaciar_hdp();
        let palabras = self.paso as usize / 4 * self.alto as usize;
        let mut v = vec![0u32; palabras];
        // SAFETY: el búfer tiene `palabras` palabras.
        unsafe { core::ptr::copy_nonoverlapping(self.bufer.puntero().cast::<u32>(), v.as_mut_ptr(), palabras) };
        v
    }

    fn palabra(&self, x: u32, y: u32) -> u32 {
        let i = y as usize * (self.paso as usize / 4) + x as usize;
        // SAFETY: las pruebas piden puntos dentro del lienzo.
        unsafe { self.bufer.puntero().cast::<u32>().add(i).read_volatile() }
    }

    fn poner(&self, x: u32, y: u32, v: u32) {
        let i = y as usize * (self.paso as usize / 4) + x as usize;
        // SAFETY: las pruebas piden puntos dentro del lienzo.
        unsafe { self.bufer.puntero().cast::<u32>().add(i).write_volatile(v) }
    }
}

/// Igualdad del búfer entero; la falla dice dónde difiere primero y cuánto.
fn comparar(grafica: &[u32], procesador: &[u32], paso: u32) -> R<usize> {
    let distintas = grafica.iter().zip(procesador).filter(|(a, b)| a != b).count();
    let Some(i) = grafica.iter().zip(procesador).position(|(a, b)| a != b) else {
        return Ok(grafica.len());
    };
    let ancho = paso as usize / 4;
    Err(Falla::nueva(format!(
        "{} de {} palabras distintas; la primera en ({}, {}): la gráfica dejó {:#010x} y el procesador {:#010x}",
        distintas,
        grafica.len(),
        i % ancho,
        i / ancho,
        grafica[i],
        procesador[i]
    )))
}

/// Los orígenes de las comparaciones. Se entregan a cada caso para que vivan
/// lo mismo que su destino.
#[derive(Clone, Copy)]
struct Fuentes<'i> {
    xrgb: Imagen<'i>,
    argb: Imagen<'i>,
    diez: Imagen<'i>,
    nv12: Nv12<'i>,
}

/// Las operaciones de un caso sobre un destino.
type Caso<'c> = dyn for<'i> Fn(Imagen<'i>, Fuentes<'i>) -> Vec<Operacion<'i>> + 'c;

struct Banco<'a> {
    equipo: Equipo<'a>,
    acel: Aceleracion,
    hechos: Vec<(String, R<String>)>,
    rescatar: &'a dyn Fn() -> Option<String>,
}

const ANCHO: u32 = 300;
const ALTO: u32 = 180;

impl<'a> Banco<'a> {
    fn anotar(&mut self, nombre: &str, r: R<String>) {
        let mut r = r;
        if let Err(e) = &r {
            // Un motor colgado haría fallar, con su espera, a todo lo que sigue.
            if let Some(texto) = (self.rescatar)() {
                let otra = self.acel.reanudar(self.equipo.memoria).err().map_or(String::new(), |f| format!("; al preparar otra vez la aceleración: {}", f));
                r = Err(Falla::nueva(format!("{}\n{}{}", e, texto, otra)));
            }
        }
        self.hechos.push((nombre.to_string(), r));
    }

    /// Corre las operaciones por el procesador en un lienzo y por `motor` en
    /// otro igual, y compara.
    fn comparado(&mut self, fuentes: Fuentes, formato: FormatoPixel, motor: Preferencia, operaciones: &Caso) -> R<String> {
        let mem = self.equipo.memoria;
        let grafica = Lienzo::nuevo(mem, Clase::Video, ANCHO, ALTO, formato, 7)?;
        let referencia = Lienzo::nuevo(mem, Clase::Sistema, ANCHO, ALTO, formato, 7)?;
        self.acel.preferir(Preferencia::Procesador);
        let ops = operaciones(referencia.imagen()?, fuentes);
        self.acel.lote(&self.equipo, &ops)?;
        self.acel.preferir(motor);
        let ops = operaciones(grafica.imagen()?, fuentes);
        let inicio = Instante::ahora();
        let valla = self.acel.lote(&self.equipo, &ops);
        let hecho = valla.and_then(|v| self.acel.esperar(&self.equipo, v, PLAZO_US));
        self.acel.preferir(Preferencia::Automatica);
        hecho?;
        let tardo = inicio.transcurrido();
        let iguales = comparar(&grafica.leer(mem), &referencia.leer(mem), grafica.paso)?;
        Ok(format!("{} palabras iguales a las del procesador; la gráfica tardó {}", iguales, tardo))
    }

    fn caso(&mut self, fuentes: Fuentes, nombre: &str, formato: FormatoPixel, motor: Preferencia, operaciones: &Caso) {
        let r = self.comparado(fuentes, formato, motor, operaciones);
        self.anotar(nombre, r);
    }
}

/// Valores que se pueden calcular a mano, por el procesador.
fn conocidos(b: &mut Banco) -> R<String> {
    let mem = b.equipo.memoria;
    b.acel.preferir(Preferencia::Procesador);
    let fondo = Lienzo::nuevo(mem, Clase::Sistema, 4, 1, Xrgb8888, 1)?;
    let frente = Lienzo::nuevo(mem, Clase::Sistema, 4, 1, Argb8888, 2)?;
    for x in 0..4 {
        fondo.poner(x, 0, pixel(Xrgb8888, 0, 0, 255, 255));
        // Rojo al 50 %, premultiplicado.
        frente.poner(x, 0, 0x8080_0000);
    }
    b.acel.mezclar(&b.equipo, fondo.imagen()?, 0, 0, frente.imagen()?, Rect::nuevo(0, 0, 4, 1), 255)?;
    let mezcla = fondo.palabra(0, 0);
    if mezcla != 0xff80_007f {
        return Err(Falla::nueva(format!("medio rojo sobre azul dio {:#010x} en vez de 0xff80007f", mezcla)));
    }
    frente.poner(0, 0, 0xff00_0000);
    frente.poner(1, 0, 0xffff_ffff);
    b.acel.escalar(&b.equipo, fondo.imagen()?, Rect::nuevo(0, 0, 4, 1), frente.imagen()?, Rect::nuevo(0, 0, 2, 1), Filtro::Bilineal)?;
    let grises: Vec<u32> = (0..4).map(|x| fondo.palabra(x, 0) & 0xff).collect();
    if grises != [0, 64, 191, 255] {
        return Err(Falla::nueva(format!("bilineal de 0 y 255 a 4 píxeles dio {:?} en vez de [0, 64, 191, 255]", grises)));
    }
    // NV12 de 2×2: dos píxeles blancos y dos negros, sin color.
    let blanco_y_negro = mem.reservar(Clase::Sistema, 768, 4096)?;
    for (desde, valor) in [(0usize, 235u8), (1, 16), (256, 235), (257, 16), (512, 128), (513, 128)] {
        // SAFETY: desplazamientos dentro de los 768 bytes.
        unsafe { blanco_y_negro.puntero().add(desde).write_volatile(valor) };
    }
    b.acel.nv12(&b.equipo, ConversionNv12 {
        destino: fondo.imagen()?,
        zona: Rect::nuevo(0, 0, 2, 1),
        origen: Nv12::nueva(&*blanco_y_negro, 0, 512, 2, 2, 256)?,
        zona_origen: Rect::nuevo(0, 0, 2, 2),
        matriz: Matriz::Bt601Limitado,
        filtro: Filtro::Vecino,
        orientacion: Orientacion {
            giro: Giro::Ninguno,
            espejo: false,
        },
    })?;
    let (claro, oscuro) = (fondo.palabra(0, 0), fondo.palabra(1, 0));
    if claro != 0xffff_ffff || oscuro != 0xff00_0000 {
        return Err(Falla::nueva(format!("NV12 blanco y negro dio {:#010x} y {:#010x}", claro, oscuro)));
    }
    b.acel.preferir(Preferencia::Automatica);
    Ok("mezcla 0xff80007f, bilineal [0, 64, 191, 255] y NV12 blanco y negro exactos".to_string())
}

/// Lo que no cabe se rechaza y lo que cae fuera no toca nada.
fn limites(b: &mut Banco) -> R<String> {
    let mem = b.equipo.memoria;
    let lienzo = Lienzo::nuevo(mem, Clase::Sistema, 64, 16, Xrgb8888, 3)?;
    let otro = Lienzo::nuevo(mem, Clase::Sistema, 64, 16, Xrgb8888, 4)?;
    let antes = lienzo.leer(mem);
    let debe_fallar = |que: &str, r: Result<(), Falla>| -> R<()> {
        match r {
            Ok(()) => Err(Falla::nueva(format!("{}: se aceptó", que))),
            Err(_) => Ok(()),
        }
    };
    debe_fallar(
        "una imagen más alta que su búfer",
        Imagen::nueva(&*lienzo.bufer, 0, 64, 4000, 256, Xrgb8888).map(drop),
    )?;
    debe_fallar("un paso no múltiplo de 256", Imagen::nueva(&*lienzo.bufer, 0, 64, 4, 260, Xrgb8888).map(drop))?;
    let fuera = b.acel.escalar(&b.equipo, lienzo.imagen()?, Rect::nuevo(0, 0, 8, 8), otro.imagen()?, Rect::nuevo(60, 0, 8, 8), Filtro::Vecino);
    debe_fallar("un origen que se sale de su imagen", fuera.map(drop))?;
    let valla = b.acel.llenar(&b.equipo, lienzo.imagen()?, Rect::nuevo(64, 0, 10, 10), 0)?;
    b.acel.copiar(&b.equipo, lienzo.imagen()?, -100, 0, otro.imagen()?, Rect::nuevo(0, 0, 64, 16))?;
    b.acel.esperar(&b.equipo, valla, PLAZO_US)?;
    comparar(&lienzo.leer(mem), &antes, lienzo.paso)?;
    Ok("imágenes y zonas fuera de límites rechazadas; lo recortado del todo no escribe".to_string())
}

#[allow(clippy::too_many_arguments)]
fn componer<'i>(
    destino: Imagen<'i>,
    zona: Rect,
    origen: Imagen<'i>,
    zona_origen: Rect,
    filtro: Filtro,
    orientacion: Orientacion,
    alfa: u8,
    mezclar: bool,
) -> Operacion<'i> {
    Operacion::Componer(Composicion {
        destino,
        zona,
        origen,
        zona_origen,
        filtro,
        orientacion,
        alfa,
        mezclar,
    })
}

fn operaciones_de_igualdad(b: &mut Banco) -> R<()> {
    use Preferencia::{Computo, Copias};
    let mem = b.equipo.memoria;
    // Unos orígenes en memoria de sistema (la gráfica los lee por la GART) y
    // otro en la de video.
    let xrgb = Lienzo::nuevo(mem, Clase::Sistema, ANCHO, ALTO, Xrgb8888, 11)?;
    let argb = Lienzo::nuevo(mem, Clase::Video, ANCHO, ALTO, Argb8888, 12)?;
    let diez = Lienzo::nuevo(mem, Clase::Sistema, ANCHO, ALTO, Xrgb2101010, 13)?;
    // NV12 con ruido en los dos planos: 160×96, paso 256.
    let yuv = mem.reservar(Clase::Sistema, 256 * (96 + 48), 4096)?;
    let mut x = 0x1357_9bdfu32;
    for i in 0..256 * (96 + 48) {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        // SAFETY: `i` está dentro del búfer.
        unsafe { yuv.puntero().add(i).write_volatile((x >> 8) as u8) };
    }
    mem.vaciar_hdp();
    let f = Fuentes {
        xrgb: xrgb.imagen()?,
        argb: argb.imagen()?,
        diez: diez.imagen()?,
        nv12: Nv12::nueva(&*yuv, 0, 256 * 96, 160, 96, 256)?,
    };

    for (nombre, motor) in [("copias", Copias), ("cómputo", Computo)] {
        b.caso(f, &format!("llenar una zona recortada ({})", nombre), Xrgb8888, motor, &|d, _| {
            vec![Operacion::Llenar {
                destino: d,
                zona: Rect::nuevo(-5, 7, 200, 101),
                valor: 0x1234_5678,
            }]
        });
        b.caso(f, &format!("llenar la superficie entera ({})", nombre), Xrgb8888, motor, &|d, _| {
            vec![Operacion::Llenar {
                destino: d,
                zona: Rect::nuevo(0, 0, ANCHO, ALTO),
                valor: 0xa5a5_5a5a,
            }]
        });
        b.caso(f, &format!("copiar un rectángulo ({})", nombre), Xrgb8888, motor, &|d, f| {
            vec![Operacion::Copiar {
                destino: d,
                x: 21,
                y: 133,
                origen: f.xrgb,
                zona_origen: Rect::nuevo(10, 5, 137, 91),
            }]
        });
        b.caso(f, &format!("desplazar sobre sí misma ({})", nombre), Xrgb8888, motor, &|d, _| {
            vec![Operacion::Copiar {
                destino: d,
                x: 0,
                y: 0,
                origen: d,
                zona_origen: Rect::nuevo(3, 16, ANCHO - 3, ALTO - 16),
            }]
        });
    }

    let derecha = Orientacion::default();
    for (nombre, alfa) in [("premultiplicado", 255u8), ("con alfa global", 128)] {
        b.caso(f, &format!("mezclar {}", nombre), Xrgb8888, Computo, &|d, f| {
            vec![componer(d, Rect::nuevo(13, 9, 151, 77), f.argb, Rect::nuevo(1, 2, 151, 77), Filtro::Vecino, derecha, alfa, true)]
        });
    }
    for (nombre, filtro) in [("vecino", Filtro::Vecino), ("bilineal", Filtro::Bilineal)] {
        b.caso(f, &format!("ampliar {}", nombre), Xrgb8888, Computo, &|d, f| {
            vec![componer(d, Rect::nuevo(5, 3, 271, 163), f.argb, Rect::nuevo(7, 11, 37, 29), filtro, derecha, 255, false)]
        });
        b.caso(f, &format!("reducir {} mezclando", nombre), Argb8888, Computo, &|d, f| {
            vec![componer(d, Rect::nuevo(-11, 4, 57, 41), f.argb, Rect::nuevo(0, 0, 200, 120), filtro, derecha, 200, true)]
        });
    }
    b.caso(f, "convertir XRGB a 2101010", Xrgb2101010, Computo, &|d, f| {
        vec![componer(d, Rect::nuevo(9, 9, 120, 90), f.xrgb, Rect::nuevo(0, 0, 120, 90), Filtro::Vecino, derecha, 255, false)]
    });
    b.caso(f, "convertir 2101010 a ARGB", Argb8888, Computo, &|d, f| {
        vec![componer(d, Rect::nuevo(9, 9, 120, 90), f.diez, Rect::nuevo(4, 4, 120, 90), Filtro::Vecino, derecha, 255, false)]
    });
    b.caso(f, "mezclar y ampliar en 2101010", Xrgb2101010, Computo, &|d, f| {
        vec![componer(d, Rect::nuevo(0, 0, 250, 170), f.diez, Rect::nuevo(0, 0, 99, 66), Filtro::Bilineal, derecha, 99, true)]
    });
    for (nombre, giro, espejo) in [
        ("girar 90°", Giro::Grados90, false),
        ("girar 180°", Giro::Grados180, false),
        ("girar 270°", Giro::Grados270, false),
        ("reflejar", Giro::Ninguno, true),
        ("girar 90° y reflejar", Giro::Grados90, true),
    ] {
        b.caso(f, nombre, Xrgb8888, Computo, &|d, f| {
            let de_lado = matches!(giro, Giro::Grados90 | Giro::Grados270);
            let zona = if de_lado { Rect::nuevo(8, 4, 83, 131) } else { Rect::nuevo(8, 4, 131, 83) };
            vec![componer(d, zona, f.xrgb, Rect::nuevo(3, 6, 131, 83), Filtro::Vecino, Orientacion { giro, espejo }, 255, false)]
        });
    }

    use Giro::{Grados90, Ninguno};
    for (nombre, formato, matriz, filtro, zona, giro) in [
        ("NV12 BT.709 a XRGB ampliado bilineal", Xrgb8888, Matriz::Bt709Limitado, Filtro::Bilineal, Rect::nuevo(3, 2, 290, 170), Ninguno),
        ("NV12 BT.601 completo a 2101010 vecino", Xrgb2101010, Matriz::Bt601Completo, Filtro::Vecino, Rect::nuevo(10, 10, 120, 80), Ninguno),
        ("NV12 BT.601 a XRGB girado 90°", Xrgb8888, Matriz::Bt601Limitado, Filtro::Vecino, Rect::nuevo(20, 5, 90, 150), Grados90),
        ("NV12 BT.709 completo a ARGB bilineal", Argb8888, Matriz::Bt709Completo, Filtro::Bilineal, Rect::nuevo(0, 0, 157, 91), Ninguno),
    ] {
        b.caso(f, nombre, formato, Computo, &|d, f| {
            vec![Operacion::Nv12(ConversionNv12 {
                destino: d,
                zona,
                origen: f.nv12,
                zona_origen: Rect::nuevo(2, 4, 150, 90),
                matriz,
                filtro,
                orientacion: Orientacion { giro, espejo: false },
            })]
        });
    }

    b.caso(f, "lote de llenar, copiar y mezclar en una valla", Xrgb8888, Preferencia::Automatica, &|d, f| {
        vec![
            Operacion::Llenar {
                destino: d,
                zona: Rect::nuevo(0, 0, 200, 150),
                valor: pixel(Xrgb8888, 10, 20, 30, 255),
            },
            Operacion::Copiar {
                destino: d,
                x: 50,
                y: 20,
                origen: f.xrgb,
                zona_origen: Rect::nuevo(0, 0, 100, 100),
            },
            componer(d, Rect::nuevo(30, 40, 160, 100), f.argb, Rect::nuevo(0, 0, 160, 100), Filtro::Vecino, derecha, 180, true),
            Operacion::Copiar {
                destino: d,
                x: 190,
                y: 90,
                origen: d,
                zona_origen: Rect::nuevo(30, 40, 100, 80),
            },
        ]
    });
    Ok(())
}

const GRANDE_ANCHO: u32 = 1920;
const GRANDE_ALTO: u32 = 1080;

/// Repite un lote y dice los MiB por segundo de destino escrito.
fn medir(b: &mut Banco, motor: Preferencia, veces: u32, ops: &[Operacion]) -> R<String> {
    b.acel.preferir(motor);
    let inicio = Instante::ahora();
    let mut valla = Valla(0);
    let mut fallo = None;
    for _ in 0..veces {
        match b.acel.lote(&b.equipo, ops) {
            Ok(v) => valla = v,
            Err(e) => {
                fallo = Some(e);
                break;
            }
        }
    }
    let espera = b.acel.esperar(&b.equipo, valla, PLAZO_US);
    b.acel.preferir(Preferencia::Automatica);
    if let Some(e) = fallo {
        return Err(e);
    }
    espera?;
    let ns = inicio.transcurrido().como_ns().max(1);
    let bytes = u64::from(GRANDE_ANCHO) * u64::from(GRANDE_ALTO) * 4 * u64::from(veces);
    let mib_s = (u128::from(bytes) * 1_000_000_000 / u128::from(ns) / (1 << 20)) as u64;
    Ok(format!("{} MiB/s ({} veces 1920×1080 en {} us)", mib_s, veces, ns / 1000))
}

fn velocidades(b: &mut Banco) -> R<()> {
    let mem = b.equipo.memoria;
    for (donde, clase, motores) in [
        (
            "",
            Clase::Video,
            &[("copias", Preferencia::Copias), ("cómputo", Preferencia::Computo)][..],
        ),
        (" en memoria de sistema", Clase::Sistema, &[("procesador", Preferencia::Procesador)][..]),
    ] {
        let destino = Lienzo::nuevo(mem, clase, GRANDE_ANCHO, GRANDE_ALTO, Xrgb8888, 21)?;
        let origen = Lienzo::nuevo(mem, clase, GRANDE_ANCHO, GRANDE_ALTO, Argb8888, 22)?;
        let yuv = mem.reservar(clase, 2048 * (1080 + 540), 4096)?;
        let d = destino.imagen()?;
        let o = origen.imagen()?;
        let todo = Rect::nuevo(0, 0, GRANDE_ANCHO, GRANDE_ALTO);
        let llenar = [Operacion::Llenar {
            destino: d,
            zona: todo,
            valor: 0xff20_4060,
        }];
        let copiar = [Operacion::Copiar {
            destino: d,
            x: 0,
            y: 0,
            origen: Imagen::nueva(&*origen.bufer, 0, GRANDE_ANCHO, GRANDE_ALTO, origen.paso, Xrgb8888)?,
            zona_origen: todo,
        }];
        let base = Composicion {
            destino: d,
            zona: todo,
            origen: o,
            zona_origen: todo,
            filtro: Filtro::Vecino,
            orientacion: Orientacion::default(),
            alfa: 255,
            mezclar: true,
        };
        let mezclar = [Operacion::Componer(base)];
        let escalar = [Operacion::Componer(Composicion {
            zona_origen: Rect::nuevo(0, 0, 960, 540),
            filtro: Filtro::Bilineal,
            mezclar: false,
            ..base
        })];
        let convertir = [Operacion::Nv12(ConversionNv12 {
            destino: d,
            zona: todo,
            origen: Nv12::nueva(&*yuv, 0, 2048 * 1080, GRANDE_ANCHO, GRANDE_ALTO, 2048)?,
            zona_origen: todo,
            matriz: Matriz::Bt709Limitado,
            filtro: Filtro::Vecino,
            orientacion: Orientacion::default(),
        })];
        for (nombre, motor) in motores {
            let veces = if *motor == Preferencia::Procesador { 2 } else { 8 };
            let mut lista: Vec<(&str, &[Operacion])> = vec![("llenar", &llenar), ("copiar", &copiar)];
            if *motor != Preferencia::Copias {
                lista.extend([("mezclar", &mezclar[..]), ("escalar bilineal", &escalar), ("NV12 a XRGB", &convertir)]);
            }
            for (que, ops) in lista {
                let r = medir(b, *motor, veces, ops);
                b.anotar(&format!("velocidad de {} por {}{}", que, nombre, donde), r);
            }
        }
    }
    Ok(())
}

/// Todas las pruebas de la aceleración. `rescatar` recupera los motores que
/// una prueba haya dejado colgados y dice qué hizo.
pub fn probar<G: Anillos>(gpu: &G, mem: &dyn MemoriaVideo, rescatar: &dyn Fn() -> Option<String>) -> Vec<(String, R<String>)> {
    let acel = match Aceleracion::nueva(gpu, mem) {
        Ok(a) => a,
        Err(e) => return vec![("preparar la aceleración".to_string(), Err(e))],
    };
    let mut b = Banco {
        equipo: Equipo { anillos: gpu, memoria: mem },
        acel,
        hechos: Vec::new(),
        rescatar,
    };
    let r = conocidos(&mut b);
    b.acel.preferir(Preferencia::Automatica);
    b.anotar("valores conocidos por procesador", r);
    let r = limites(&mut b);
    b.anotar("límites y recorte", r);
    if let Err(e) = operaciones_de_igualdad(&mut b) {
        b.anotar("preparar las comparaciones", Err(e));
    }
    if let Err(e) = velocidades(&mut b) {
        b.anotar("preparar las medidas de velocidad", Err(e));
    }
    let informe = b.acel.informe();
    let r = b.acel.esperar_todo(&b.equipo).map(|()| informe);
    b.anotar("cuenta de lotes", r);
    b.hechos
}
