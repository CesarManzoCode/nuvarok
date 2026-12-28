//! Lo que el dibujo promete, comprobado en la gráfica: píxeles conocidos de
//! cada función de la tubería, y clientes que hacen lo suyo o se salen de ello.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::cuadro::{AnchoIndice, Comparacion, Cuadro, Llamada, Mezcla, Profundidad, Propios, Rectangulo, Recurso, Sombreado, ValorRecurso, Vertice, largo_profundidad};
use super::pm4::{self, Ordenes, alta, baja};
use super::rdna;
use super::recursos::{self, Borde, Filtro, Textura, Zona};
use super::registros::*;
use super::sombreadores::{ENTRADA_CENTRO, Incluido, Programa, ProgramaGfx9 as _};
use super::trabajos::{Dibujo, INICIO_CLIENTE};
use super::{Grafica, escribir, leer, revisor};
use crate::interfaz::{Bufer, Clase, Falla, FormatoPixel, MemoriaVideo, Motor, R, Superficie};
use crate::motor::paquetes;
use crate::motor::perfil::Gen;

const LADO: u32 = 64;
const PASO: u32 = 256;
const LARGO_IMAGEN: usize = (PASO * LADO) as usize;

// Reparto de la memoria de una escena: imagen, geometría y textura.
const EN_GEOMETRIA: usize = LARGO_IMAGEN;
const EN_INDICES: usize = EN_GEOMETRIA + 2048;
const EN_TEXTURA: usize = EN_GEOMETRIA + 4096;
const EN_CODIGO: usize = EN_TEXTURA + 4096;
const LARGO_ESCENA: usize = EN_CODIGO + 4096;

const NEGRO: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const ROJO: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const VERDE: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const AZUL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

struct Banco<'a> {
    d: &'a mut Dibujo,
    gpu: &'a dyn Grafica,
    mem: &'a dyn MemoriaVideo,
}

/// Corre todas las pruebas en orden; cada una con su resultado.
pub fn probar(d: &mut Dibujo, gpu: &dyn Grafica, mem: &dyn MemoriaVideo) -> Vec<(String, R<String>)> {
    let mut b = Banco { d, gpu, mem };
    let pruebas: [(&str, fn(&mut Banco) -> R<String>); 11] = [
        ("dibujo: triángulo de color, regla de bordes y recorte", triangulo),
        ("dibujo: color interpolado entre vértices", interpolacion),
        ("dibujo: textura con filtro bilineal", textura),
        ("dibujo: textura con alfa", textura_alfa),
        ("dibujo: mezcla alfa", mezcla),
        ("dibujo: prueba de profundidad", profundidad),
        ("dibujo: órdenes privilegiadas de un cliente, rechazadas", rechazos),
        ("dibujo: cliente que dibuja con sus sombreadores", cliente_dibuja),
        ("dibujo: cliente con órdenes de cómputo", cliente_computo),
        ("dibujo: cliente con órdenes de copia", cliente_copia),
        ("dibujo: cliente que toca memoria ajena", cliente_ajeno),
    ];
    pruebas.into_iter().map(|(nombre, f)| (String::from(nombre), f(&mut b))).collect()
}

fn exigir(bien: bool, texto: impl FnOnce() -> String) -> R<()> {
    if bien { Ok(()) } else { Err(Falla::nueva(texto())) }
}

/// Un triángulo por cada tres vértices, con su índice.
fn cargar(memoria: &dyn Bufer, vertices: &[Vertice]) -> R<()> {
    let v: Vec<u32> = vertices.iter().flat_map(|v| v.palabras()).collect();
    exigir(v.len() * 4 <= EN_INDICES - EN_GEOMETRIA, || format!("{} vértices no caben en la escena", vertices.len()))?;
    escribir(memoria, EN_GEOMETRIA, &v)?;
    let i: Vec<u32> = (0..vertices.len() as u32).collect();
    escribir(memoria, EN_INDICES, &i)
}

/// Rectángulo en coordenadas de ventana (de -1 a 1) con la textura entera.
fn rectangulo(x0: f32, y0: f32, x1: f32, y1: f32, z: f32, color: [f32; 4]) -> [Vertice; 6] {
    let v = |x, y, u, t| Vertice { posicion: [x, y, z, 1.0], color, textura: [u, t] };
    let (a, b, c, d) = (v(x0, y0, 0.0, 0.0), v(x1, y0, 1.0, 0.0), v(x0, y1, 0.0, 1.0), v(x1, y1, 1.0, 1.0));
    [a, b, c, c, b, d]
}

/// Llamada con los vértices `desde..desde + cuenta` de la escena que empieza en
/// `base`.
fn llamada(base: u64, desde: u32, cuenta: u32, sombreado: Sombreado) -> Llamada {
    Llamada::nueva(
        Zona::nueva(base + EN_GEOMETRIA as u64, (EN_INDICES - EN_GEOMETRIA) as u64),
        Zona::nueva(base + EN_INDICES as u64 + u64::from(desde) * 4, u64::from(cuenta) * 4),
        AnchoIndice::Bits32,
        cuenta,
        sombreado,
    )
}

fn imagen(base: u64) -> Superficie {
    Superficie { direccion: base, ancho: LADO, alto: LADO, paso: PASO, formato: FormatoPixel::Argb8888 }
}

fn cuadro(base: u64, fondo: [f32; 4], dibujos: Vec<Llamada>) -> Cuadro {
    Cuadro { destino: imagen(base), profundidad: None, limpiar: Some(fondo), limpiar_z: None, dibujos }
}

fn pixel(memoria: &dyn Bufer, x: u32, y: u32) -> R<u32> {
    leer(memoria, (y * PASO + x * 4) as usize)
}

/// Comprueba un píxel (0xAARRGGBB) con `margen` por componente.
fn comparar(memoria: &dyn Bufer, x: u32, y: u32, esperado: u32, margen: u32) -> R<()> {
    let p = pixel(memoria, x, y)?;
    let bien = (0..4).all(|n| (p >> (n * 8) & 0xFF).abs_diff(esperado >> (n * 8) & 0xFF) <= margen);
    exigir(bien, || format!("el píxel ({}, {}) es {:#010x} y se esperaba {:#010x} (margen {})", x, y, p, esperado, margen))
}

impl Banco<'_> {
    fn escena(&self) -> R<Box<dyn Bufer>> {
        self.mem.reservar(Clase::Video, LARGO_ESCENA, 4096)
    }

    fn correr(&mut self, c: &Cuadro, memorias: &[&dyn Bufer]) -> R<()> {
        let t = self.d.dibujar(self.gpu, self.mem, c, memorias)?;
        let r = self.d.esperar(self.gpu, t);
        self.mem.vaciar_hdp();
        r
    }

    /// Corre `f` con un cliente recién abierto que tiene `memoria` mapeada en
    /// `INICIO_CLIENTE`, y lo cierra pase lo que pase.
    fn con_cliente<T>(&mut self, memoria: &Rc<dyn Bufer>, f: impl FnOnce(&mut Self, u32) -> R<T>) -> R<T> {
        let id = self.d.abrir(self.gpu, self.mem)?;
        let r = self.d.mapear(id, INICIO_CLIENTE, memoria.clone(), true, true).and_then(|()| f(self, id));
        self.d.cerrar(self.gpu, id)?;
        r
    }

    fn ordenar(&mut self, id: u32, motor: Motor, palabras: &[u32]) -> R<()> {
        let t = self.d.ordenar(self.gpu, self.mem, id, motor, palabras)?;
        let r = self.d.esperar(self.gpu, t);
        self.mem.vaciar_hdp();
        r
    }
}

fn medio_triangulo(color: [[f32; 4]; 3]) -> [Vertice; 3] {
    let v = |x, y, color| Vertice { posicion: [x, y, 0.0, 1.0], color, textura: [0.0; 2] };
    [v(-1.0, -1.0, color[0]), v(1.0, -1.0, color[1]), v(-1.0, 1.0, color[2])]
}

fn triangulo(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    cargar(&*m, &medio_triangulo([ROJO; 3]))?;
    let base = m.direccion();
    b.correr(&cuadro(base, AZUL, vec![llamada(base, 0, 3, Sombreado::Color)]), &[&*m])?;
    comparar(&*m, 0, 0, 0xFFFF_0000, 0)?;
    comparar(&*m, 62, 0, 0xFFFF_0000, 0)?;
    comparar(&*m, 0, 62, 0xFFFF_0000, 0)?;
    comparar(&*m, 63, 63, 0xFF00_00FF, 0)?;
    let mut rojos = 0;
    for y in 0..LADO {
        for x in 0..LADO {
            match pixel(&*m, x, y)? {
                0xFFFF_0000 => rojos += 1,
                0xFF00_00FF => {}
                p => return Err(Falla::nueva(format!("el píxel ({}, {}) es {:#010x}: ni el triángulo ni el fondo", x, y, p))),
            }
        }
    }
    // La diagonal pasa por el centro de 64 píxeles y es borde derecho: no entran.
    let esperados = LADO * (LADO - 1) / 2;
    exigir(rojos == esperados, || format!("el triángulo pintó {} píxeles y son {}", rojos, esperados))?;

    let mut l = llamada(base, 0, 3, Sombreado::Color);
    l.recorte = Some(Rectangulo { x: 8, y: 4, ancho: 10, alto: 6 });
    b.correr(&cuadro(base, NEGRO, vec![l]), &[&*m])?;
    let mut dentro = 0;
    for y in 0..LADO {
        for x in 0..LADO {
            let esperado = if (8..18).contains(&x) && (4..10).contains(&y) { 0xFFFF_0000 } else { 0xFF00_0000 };
            comparar(&*m, x, y, esperado, 0)?;
            dentro += u32::from(esperado == 0xFFFF_0000);
        }
    }
    Ok(format!("{} píxeles del triángulo y {} del recorte, todos en su sitio", rojos, dentro))
}

fn interpolacion(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    cargar(&*m, &medio_triangulo([ROJO, VERDE, AZUL]))?;
    let base = m.direccion();
    let mut l = llamada(base, 0, 3, Sombreado::Color);
    // La mitad de cada color por el color del dibujo.
    l.color = [0.5, 0.5, 0.5, 1.0];
    b.correr(&cuadro(base, NEGRO, vec![l]), &[&*m])?;
    for (x, y) in [(0, 0), (16, 16), (40, 10), (5, 50)] {
        let verde = (x * 2 + 1) * 255 / (LADO * 4);
        let azul = (y * 2 + 1) * 255 / (LADO * 4);
        let rojo = 255 / 2 - verde - azul;
        comparar(&*m, x, y, 0xFF00_0000 | rojo << 16 | verde << 8 | azul, 2)?;
    }
    Ok(String::from("cuatro puntos con el color que les toca"))
}

/// Pone una textura de 2×2 en la escena y la describe.
fn poner_textura(m: &dyn Bufer, base: u64, texeles: [u32; 4], formato: FormatoPixel) -> R<Textura> {
    escribir(m, EN_TEXTURA, &texeles[..2])?;
    escribir(m, EN_TEXTURA + PASO as usize, &texeles[2..])?;
    let superficie = Superficie { direccion: base + EN_TEXTURA as u64, ancho: 2, alto: 2, paso: PASO, formato };
    Ok(Textura { superficie, filtro: Filtro::Bilineal, borde: Borde::Estirar })
}

fn textura(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    let base = m.direccion();
    cargar(&*m, &rectangulo(-1.0, -1.0, 1.0, 1.0, 0.0, [1.0; 4]))?;
    let t = poner_textura(&*m, base, [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0x00FF_FFFF], FormatoPixel::Xrgb8888)?;
    b.correr(&cuadro(base, NEGRO, vec![llamada(base, 0, 6, Sombreado::Textura(t))]), &[&*m])?;
    // Hasta el centro de cada téxel de la orilla, su color exacto.
    comparar(&*m, 0, 0, 0xFFFF_0000, 0)?;
    comparar(&*m, 63, 0, 0xFF00_FF00, 0)?;
    comparar(&*m, 0, 63, 0xFF00_00FF, 0)?;
    comparar(&*m, 63, 63, 0xFFFF_FFFF, 0)?;
    // Entre dos téxeles, en proporción: x = 31 está a 31/64 del segundo.
    comparar(&*m, 31, 0, 0xFF83_7C00, 3)?;
    comparar(&*m, 32, 0, 0xFF7C_8300, 3)?;
    comparar(&*m, 0, 32, 0xFF7C_0083, 3)?;

    let cercana = Textura { filtro: Filtro::Vecino, ..t };
    b.correr(&cuadro(base, NEGRO, vec![llamada(base, 0, 6, Sombreado::Textura(cercana))]), &[&*m])?;
    comparar(&*m, 31, 0, 0xFFFF_0000, 0)?;
    comparar(&*m, 32, 0, 0xFF00_FF00, 0)?;
    comparar(&*m, 31, 32, 0xFF00_00FF, 0)?;
    Ok(String::from("esquinas exactas, mezcla en el centro y filtro de vecino"))
}

fn textura_alfa(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    let base = m.direccion();
    cargar(&*m, &rectangulo(-1.0, -1.0, 1.0, 1.0, 0.0, [1.0; 4]))?;
    // Premultiplicada: opaco, transparente, medio rojo, medio negro.
    let mut t = poner_textura(&*m, base, [0xFFFF_0000, 0, 0x8080_0000, 0x8000_0000], FormatoPixel::Argb8888)?;
    t.filtro = Filtro::Vecino;
    let mut l = llamada(base, 0, 6, Sombreado::TexturaAlfa(t));
    l.mezcla = Mezcla::Premultiplicada;
    b.correr(&cuadro(base, AZUL, vec![l]), &[&*m])?;
    comparar(&*m, 10, 10, 0xFFFF_0000, 0)?;
    comparar(&*m, 50, 10, 0xFF00_00FF, 0)?;
    comparar(&*m, 10, 50, 0xFF80_007F, 1)?;
    comparar(&*m, 50, 50, 0xFF00_007F, 1)?;
    Ok(String::from("opaco, transparente y medio alfa sobre el fondo"))
}

fn mezcla(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    let base = m.direccion();
    cargar(&*m, &rectangulo(-1.0, -1.0, 1.0, 1.0, 0.0, [1.0; 4]))?;
    let casos = [
        (Mezcla::Ninguna, [0.5, 0.0, 0.0, 0.5], 0x8080_0000),
        (Mezcla::Premultiplicada, [0.5, 0.0, 0.0, 0.5], 0xFF80_0080),
        (Mezcla::Recta, [1.0, 0.0, 0.0, 0.25], 0xFF40_00BF),
        (Mezcla::Suma, [0.25, 0.5, 0.25, 0.0], 0xFF40_80FF),
    ];
    for (modo, color, esperado) in casos {
        let mut l = llamada(base, 0, 6, Sombreado::Color);
        l.mezcla = modo;
        l.color = color;
        b.correr(&cuadro(base, AZUL, vec![l]), &[&*m])?;
        comparar(&*m, 20, 40, esperado, 1).map_err(|f| Falla::nueva(format!("mezcla {:?}: {}", modo, f)))?;
    }
    Ok(String::from("sin mezcla, premultiplicada, recta y suma"))
}

fn profundidad(b: &mut Banco) -> R<String> {
    let m = b.escena()?;
    let largo = largo_profundidad(LADO, LADO) as usize;
    let z = b.mem.reservar(Clase::Video, largo, 65536)?;
    let base = m.direccion();
    let mut v = Vec::new();
    // Rojo a la izquierda en 0.5; verde en todo en 0.75; azul arriba en 0.25.
    v.extend(rectangulo(-1.0, -1.0, 0.0, 1.0, 0.5, ROJO));
    v.extend(rectangulo(-1.0, -1.0, 1.0, 1.0, 0.75, VERDE));
    v.extend(rectangulo(-1.0, -1.0, 1.0, 0.0, 0.25, AZUL));
    cargar(&*m, &v)?;
    let con_z = |desde| {
        let mut l = llamada(base, desde, 6, Sombreado::Color);
        l.prueba = Some(Comparacion::Menor);
        l.escribir_z = true;
        l
    };
    let c = Cuadro {
        destino: imagen(base),
        profundidad: Some(Profundidad { direccion: z.direccion() }),
        limpiar: Some(NEGRO),
        limpiar_z: Some(1.0),
        dibujos: vec![con_z(0), con_z(6), con_z(12)],
    };
    b.correr(&c, &[&*m, &*z])?;
    comparar(&*m, 10, 50, 0xFFFF_0000, 0)?;
    comparar(&*m, 50, 50, 0xFF00_FF00, 0)?;
    comparar(&*m, 10, 10, 0xFF00_00FF, 0)?;
    comparar(&*m, 50, 10, 0xFF00_00FF, 0)?;

    // La profundidad queda guardada: otro cuadro sin limpiarla la respeta.
    let mut l = con_z(6);
    l.color = [1.0, 1.0, 1.0, 1.0];
    l.prueba = Some(Comparacion::Igual);
    l.escribir_z = false;
    b.correr(&Cuadro { limpiar_z: None, dibujos: vec![l], ..c }, &[&*m, &*z])?;
    comparar(&*m, 50, 50, 0xFF00_FF00, 0)?;
    comparar(&*m, 10, 50, 0xFF00_0000, 0)?;
    comparar(&*m, 50, 10, 0xFF00_0000, 0)?;
    Ok(format!("tres planos en su orden, y guardada entre cuadros ({} KiB)", largo / 1024))
}

/// Escribe `valores` en `direccion` con el CP.
fn escribir_dato(direccion: u64, valores: &[u32]) -> Vec<u32> {
    const A_MEMORIA: u32 = 5 << 8;
    const CONFIRMAR: u32 = 1 << 20;
    let mut o = Ordenes::nueva();
    let mut c = vec![A_MEMORIA | CONFIRMAR, baja(direccion), alta(direccion)];
    c.extend_from_slice(valores);
    o.paquete(pm4::ESCRIBIR_DATO, &c);
    o.palabras
}

fn rechazos(b: &mut Banco) -> R<String> {
    let rdna = b.d.forma().rdna;
    let paquete = |orden: u8, cuerpo: &[u32]| {
        let mut o = Ordenes::nueva();
        o.paquete(orden, cuerpo);
        o.palabras
    };
    const LLAMAR_IB: u8 = 0x3F;
    const ESPERAR_MEMORIA: u8 = 0x3C;
    const VACIAR_TLB: u8 = 0x98;
    let malas: [(&str, Motor, Vec<u32>); 14] = [
        ("dato a un registro", Motor::Graficos, paquete(pm4::ESCRIBIR_DATO, &[1 << 20, 0x2000, 0, 0])),
        ("copia desde un registro", Motor::Graficos, paquete(pm4::COPIAR_DATO, &[5 << 8, 0x2000, 0, 0x1000_0000, 0])),
        ("DMA a registros", Motor::Graficos, paquete(pm4::DMA, &[0, 0x1000_0000, 0, 0x2000, 0, 1 << 27 | 4])),
        ("otro IB con su VMID", Motor::Graficos, paquete(LLAMAR_IB, &[0, 0, 1 << 23 | 16])),
        ("espera sin fin", Motor::Graficos, paquete(ESPERAR_MEMORIA, &[3 | 1 << 4, 0x1000_0000, 0, 1, u32::MAX, 10])),
        ("vaciado de TLB", Motor::Graficos, paquete(VACIAR_TLB, &[0])),
        ("escritura directa de registros", Motor::Graficos, vec![0x0000_2000, 0]),
        ("VMID de cómputo", Motor::Graficos, paquete(pm4::PONER_SOMBREADO, &[0x2E14 - BASE_SOMBREADO, 0])),
        ("sombreador privilegiado", Motor::Computo, paquete(pm4::PONER_SOMBREADO, &[COMPUTO_RECURSOS1 - BASE_SOMBREADO, 1 << 20])),
        ("reparto de los RB", Motor::Graficos, paquete(pm4::PONER_CONTEXTO, &[0xA0D4 - BASE_CONTEXTO, 0])),
        ("selección de motor de sombreado", Motor::Graficos, paquete(pm4::PONER_USUARIO, &[0xC200 - BASE_USUARIO, 0])),
        ("dibujo en el motor de cómputo", Motor::Computo, paquete(pm4::DIBUJAR_CONTADOS, &[3, 2])),
        ("paquete cortado", Motor::Graficos, vec![pm4::cabecera(pm4::ESCRIBIR_DATO, 8), 5 << 8]),
        ("registro por el motor de copias", Motor::Copias, vec![14, 0, 0]),
    ];
    for (que, motor, palabras) in &malas {
        exigir(revisor::revisar(*motor, palabras, rdna.as_ref()).is_err(), || format!("se aceptó: {} ({:x?})", que, palabras))?;
    }
    let buena = escribir_dato(INICIO_CLIENTE, &[1]);
    revisor::revisar(Motor::Graficos, &buena, rdna.as_ref())?;
    Ok(format!("{} rechazadas y una correcta aceptada", malas.len()))
}

fn cliente_dibuja(b: &mut Banco) -> R<String> {
    let m: Rc<dyn Bufer> = Rc::from(b.escena()?);
    cargar(&*m, &rectangulo(-1.0, -1.0, 1.0, 1.0, 0.0, [1.0; 4]))?;
    // Los del cliente están en su memoria: el de vértices incluido, y uno de
    // píxeles que pinta el color que lee de un recurso propio.
    const DE_VERTICES: usize = EN_CODIGO;
    const DE_PIXELES: usize = EN_CODIGO + 1024;
    let forma = b.d.forma();
    let (constante, vectoriales) = forma.rdna.map_or((&PIXELES_CONSTANTE as &[_], 4), |r| {
        let p = &r.programas.constante;
        (p.codigo, p.vectoriales as u16)
    });
    escribir(&*m, DE_VERTICES, Incluido::Vertices.codigo(forma))?;
    escribir(&*m, DE_PIXELES, constante)?;
    let base = INICIO_CLIENTE;
    let vertices = Programa { direccion: base + DE_VERTICES as u64, ..Incluido::Vertices.programa(forma, 0) };
    let pixeles = Programa {
        direccion: base + DE_PIXELES as u64,
        largo: size_of_val(constante) as u32,
        escalares: 8,
        vectoriales,
        parametros: 0,
        entradas: ENTRADA_CENTRO,
        descarta: false,
    };
    let color = [0.0f32, 1.0, 1.0, 1.0].map(f32::to_bits).to_vec();
    let propios = Propios {
        vertices,
        pixeles,
        paso_vertices: super::cuadro::LARGO_VERTICE,
        textura: None,
        recursos: vec![Recurso { desplazamiento: 0x100, valor: ValorRecurso::Constantes(color) }],
    };
    let con_propios = cuadro(base, NEGRO, vec![llamada(base, 0, 6, Sombreado::Propios(propios))]);
    let del_servicio = b.d.dibujar(b.gpu, b.mem, &con_propios, &[&*m]);
    exigir(del_servicio.is_err(), || String::from("el servicio aceptó sombreadores ajenos en su propio espacio"))?;
    b.con_cliente(&m, |b, id| {
        let t = b.d.dibujar_cliente(b.gpu, b.mem, id, &con_propios)?;
        let r = b.d.esperar(b.gpu, t);
        b.mem.vaciar_hdp();
        r?;
        for (x, y) in [(0, 0), (63, 0), (0, 63), (63, 63), (31, 32)] {
            comparar(&*m, x, y, 0xFF00_FFFF, 0)?;
        }
        // Y con los incluidos, desde el mismo espacio.
        let incluidos = cuadro(base, NEGRO, vec![llamada(base, 0, 6, Sombreado::Color)]);
        let t = b.d.dibujar_cliente(b.gpu, b.mem, id, &incluidos)?;
        let r = b.d.esperar(b.gpu, t);
        b.mem.vaciar_hdp();
        r?;
        comparar(&*m, 31, 32, 0xFFFF_FFFF, 0)
    })?;
    Ok(String::from("en su espacio, con sus sombreadores y con los incluidos"))
}

const HILOS: u32 = 64;
const SUMANDO: u32 = 0x5000;

fn cliente_computo(b: &mut Banco) -> R<String> {
    let m: Rc<dyn Bufer> = Rc::from(b.escena()?);
    let forma = b.d.forma();
    let cuenta = forma.rdna.map_or(&CUENTA as &[_], |r| r.programas.cuenta.codigo);
    escribir(&*m, EN_CODIGO, cuenta)?;
    let codigo = INICIO_CLIENTE + EN_CODIGO as u64;
    let v = recursos::bufer(forma, Zona::nueva(INICIO_CLIENTE, u64::from(HILOS) * 4), 4)?;
    let programa = Programa { direccion: codigo, largo: size_of_val(cuenta) as u32, escalares: 5, vectoriales: 2, parametros: 1, entradas: 0, descarta: false };
    let mut o = Ordenes::nueva();
    o.sombreado(COMPUTO_HILOS, &[HILOS, 1, 1]);
    o.sombreado(COMPUTO_CODIGO, &[baja(codigo >> 8), alta(codigo >> 8)]);
    const CINCO_DATOS: u32 = 5 << 1;
    let recursos1 = forma.rdna.map_or_else(|| programa.recursos1(), |r| rdna::estado::recursos1_computo(&r, r.programas.cuenta.vectoriales));
    o.sombreado(COMPUTO_RECURSOS1, &[recursos1, CINCO_DATOS]);
    o.sombreado(COMPUTO_DATOS, &[v[0], v[1], v[2], v[3], SUMANDO]);
    const ENCENDER_DESDE_CERO: u32 = 1 | 1 << 2;
    o.paquete_computo(pm4::DESPACHAR, &[1, 1, 1, ENCENDER_DESDE_CERO]);
    b.con_cliente(&m, |b, id| {
        let mut hechos = Vec::new();
        for motor in [Motor::Graficos, Motor::Computo] {
            if b.gpu.anillo(motor).is_none() {
                return Err(Falla::nueva(format!("el anillo de {:?} no está en marcha", motor)));
            }
            escribir(&*m, 0, &[0; HILOS as usize + 1])?;
            b.ordenar(id, motor, &o.palabras).map_err(|f| Falla::nueva(format!("en {:?}: {}", motor, f)))?;
            for n in 0..=HILOS {
                // Uno pasado el final sigue en cero.
                let esperado = if n < HILOS { SUMANDO + n } else { 0 };
                let hay = leer(&*m, n as usize * 4)?;
                exigir(hay == esperado, || format!("en {:?}, el hilo {} dejó {:#x} y se esperaba {:#x}", motor, n, hay, esperado))?;
            }
            hechos.push(motor);
        }
        Ok(format!("{} hilos correctos en {:?}", HILOS, hechos))
    })
}

fn cliente_copia(b: &mut Banco) -> R<String> {
    const LARGO: usize = 4096;
    let m: Rc<dyn Bufer> = Rc::from(b.escena()?);
    let patron: Vec<u32> = (0..LARGO as u32 / 4).map(|n| n.wrapping_mul(0x9E37_79B9)).collect();
    escribir(&*m, 0, &patron)?;
    escribir(&*m, LARGO, &[0; LARGO / 4])?;
    let (de, a) = (INICIO_CLIENTE, INICIO_CLIENTE + LARGO as u64);
    let mut copia = Vec::new();
    paquetes::copiar(&mut copia, b.d.forma().rdna.map_or(Gen::G9, |r| r.gen_), de, a, LARGO as u32);
    b.con_cliente(&m, |b, id| b.ordenar(id, Motor::Copias, &copia))?;
    for (n, p) in patron.iter().enumerate() {
        let hay = leer(&*m, LARGO + n * 4)?;
        exigir(hay == *p, || format!("la palabra {} es {:#x} y se esperaba {:#x}", n, hay, p))?;
    }
    Ok(format!("{} bytes iguales", LARGO))
}

fn cliente_ajeno(b: &mut Banco) -> R<String> {
    const MARCA: u32 = 0xC0DE_CAFE;
    let ajena = b.mem.reservar(Clase::Video, 4096, 4096)?;
    escribir(&*ajena, 0, &[MARCA; 4])?;
    let mala: Rc<dyn Bufer> = Rc::from(b.escena()?);
    let buena: Rc<dyn Bufer> = Rc::from(b.escena()?);
    escribir(&*buena, 0, &[0])?;
    b.mem.vaciar_hdp();
    let ajena_en = ajena.direccion();
    let informe = b.con_cliente(&buena, |b, vecino| {
        let informe = b.con_cliente(&mala, |b, id| {
            let mut r = b.ordenar(id, Motor::Graficos, &escribir_dato(ajena_en, &[0xBAD0_BAD0]));
            // El aparato puede anotar el fallo un poco después de la valla: lo
            // recoge entonces un trabajo siguiente del cliente.
            for _ in 0..200 {
                if r.is_err() {
                    break;
                }
                r = b.ordenar(id, Motor::Graficos, &escribir_dato(INICIO_CLIENTE, &[1]));
            }
            for n in 0..4 {
                let hay = leer(&*ajena, n * 4)?;
                exigir(hay == MARCA, || format!("el cliente cambió memoria ajena: la palabra {} es {:#x}", n, hay))?;
            }
            let Err(informe) = r else {
                return Err(Falla::nueva(format!("escribir en {:#x}, que no es del cliente, no dio fallo", ajena_en)));
            };
            let otro = b.ordenar(id, Motor::Graficos, &escribir_dato(INICIO_CLIENTE, &[1]));
            exigir(otro.is_err(), || String::from("el cliente que falló siguió recibiendo trabajos"))?;
            Ok(informe)
        })?;
        // El vecino, abierto desde antes, sigue como si nada.
        b.ordenar(vecino, Motor::Graficos, &escribir_dato(INICIO_CLIENTE, &[MARCA]))
            .map_err(|f| Falla::nueva(format!("el fallo de un cliente alcanzó a otro: {}", f)))?;
        let hay = leer(&*buena, 0)?;
        exigir(hay == MARCA, || format!("el vecino escribió {:#x} y quedó {:#x}", MARCA, hay))?;
        Ok(informe)
    })?;
    Ok(format!("memoria ajena intacta, el vecino sigue y el informe dice: {}", informe))
}

/// Píxeles: el color que haya en 0x100 de la tabla.
const PIXELES_CONSTANTE: [u32; 18] = [
    0xc00a_0100, 0x0000_0100, // s_load_dwordx4 s[4:7], s[0:1], 0x100
    0xbf8c_c07f,              // s_waitcnt lgkmcnt(0)
    0x7e00_0204,              // v_mov_b32_e32 v0, s4
    0x7e02_0205,              // v_mov_b32_e32 v1, s5
    0x7e04_0206,              // v_mov_b32_e32 v2, s6
    0x7e06_0207,              // v_mov_b32_e32 v3, s7
    0x7e00_1500,              // v_cvt_f16_f32_e32 v0, v0
    0x7e02_1501,              // v_cvt_f16_f32_e32 v1, v1
    0x7e04_1502,              // v_cvt_f16_f32_e32 v2, v2
    0x7e06_1503,              // v_cvt_f16_f32_e32 v3, v3
    0xd2a0_0000, 0x0002_0300, // v_pack_b32_f16 v0, v0, v1
    0xd2a0_0001, 0x0002_0702, // v_pack_b32_f16 v1, v2, v3
    0xc400_1c0f, 0x0000_0100, // exp mrt0, v0, v0, v1, v1 done compr vm
    0xbf81_0000,              // s_endpgm
];

/// Cómputo: cada hilo escribe su número más `s4` en su palabra del búfer de `s[0:3]`.
const CUENTA: [u32; 4] = [
    0x6802_0004,              // v_add_u32_e32 v1, s4, v0
    0xe070_2000, 0x8000_0100, // buffer_store_dword v1, v0, s[0:3], 0 idxen
    0xbf81_0000,              // s_endpgm
];
