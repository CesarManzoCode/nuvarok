//! Comprobaciones propias: hacen algo de verdad con el motor y miran los píxeles
//! que quedaron.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::video::cuadro::{AnchoIndice, Comparacion, Llamada, Profundidad, Sombreado, Vertice, Zona};
use controlador::familias::video::{Cuadro, Formato, FormatoPixel, INICIO_CLIENTE, Que2d, Superficie, Zona2d};
use controlador::pci::mmio::Registros;

use crate::mem;
use crate::motores::{Base, Lado, Memoria, Motores, mmu};

const LADO: u32 = 64;
const PASO: u32 = LADO * 4;
/// Cada imagen, con sitio de sobra para alinear.
const LARGO: u64 = 0x1_0000;
/// Números que ningún búfer llega a tener.
const BUFER: u32 = u32::MAX;

pub type Resultados = Vec<(String, Result<String, Fallo>)>;

fn pixel(regs: &Registros, base: u64, x: u32, y: u32) -> u32 {
    mem::leer32(regs, base + u64::from(y * PASO + x * 4))
}

fn exigir(regs: &Registros, base: u64, lista: &[(u32, u32, u32)]) -> Result<String, Fallo> {
    for &(x, y, espera) in lista {
        let v = pixel(regs, base, x, y);
        // Un paso de diferencia es redondeo.
        let cerca = v.to_le_bytes().iter().zip(espera.to_le_bytes()).all(|(a, b)| a.abs_diff(b) <= 1);
        if !cerca {
            return Err(Fallo::protocolo(format!("el píxel ({x}, {y}) quedó {v:#010x} y tenía que ser {espera:#010x}")));
        }
    }
    Ok(format!("{} píxeles correctos", lista.len()))
}

/// Las operaciones 2D, cada una por su lado.
pub fn probar_operaciones(m: &mut Motores, b: &mut Base<'_>) -> Resultados {
    let mut lista = Vec::new();
    let encendido = m.encender(b).map(|()| m.describir(b.regs));
    let sigue = encendido.is_ok();
    lista.push((String::from("arranque del motor de gráficos"), encendido));
    if !sigue {
        return lista;
    }
    let memoria = match b.vram.reservar(LARGO * 2, LARGO) {
        Ok(d) => d,
        Err(f) => {
            lista.push((String::from("memoria para probar"), Err(f)));
            return lista;
        }
    };
    let lado = |n: u32, formato| Lado {
        memoria: Memoria { bufer: BUFER - n, fisica: memoria + u64::from(n) * LARGO, largo: LARGO, sistema: false },
        ancho: LADO,
        alto: LADO,
        paso: PASO,
        formato,
    };
    let (a, otra) = (lado(0, Formato::Argb8888), lado(1, Formato::Argb8888));
    let zona = |x, y, l| Zona2d { x, y, ancho: l, alto: l };
    let todo = zona(0, 0, LADO);
    const FONDO: u32 = 0xff20_4060;
    const CUADRO: u32 = 0xffa0_1030;
    let mut paso = |nombre: &str, que: Que2d, origen: Option<(&Lado, Zona2d)>, destino: (&Lado, Zona2d), mirar: &[(u32, u32, u32)]| {
        let r = m
            .operar(b, que, origen, destino)
            .and_then(|t| m.esperar(b, t, super::PLAZO_US))
            .and_then(|()| exigir(b.regs, destino.0.memoria.fisica, mirar));
        lista.push((String::from(nombre), r));
    };
    paso("2D: llenar", Que2d::Llenar { color: FONDO }, None, (&a, todo), &[(0, 0, FONDO), (63, 63, FONDO)]);
    let bordes = [(7, 7, FONDO), (8, 8, CUADRO), (23, 23, CUADRO), (24, 24, FONDO)];
    paso("2D: llenar una parte", Que2d::Llenar { color: CUADRO }, None, (&a, zona(8, 8, 16)), &bordes);
    paso("2D: copiar", Que2d::Copiar, Some((&a, todo)), (&otra, todo), &bordes);
    let doble = [(15, 15, FONDO), (16, 16, CUADRO), (31, 31, CUADRO), (0, 31, FONDO)];
    paso("2D: escalar", Que2d::Escalar { bilineal: false }, Some((&a, zona(0, 0, 16))), (&otra, zona(0, 0, 32)), &doble);
    let girada = lado(1, Formato::Abgr8888);
    let girados = [(0, 0, 0xff60_4020), (8, 8, 0xff30_10a0)];
    paso("2D: convertir", Que2d::Convertir, Some((&a, todo)), (&girada, todo), &girados);
    paso("2D: preparar la mezcla", Que2d::Llenar { color: 0x8040_0000 }, None, (&a, todo), &[(5, 5, 0x8040_0000)]);
    paso("2D: preparar el fondo", Que2d::Llenar { color: 0xff00_00ff }, None, (&otra, todo), &[(5, 5, 0xff00_00ff)]);
    let mezclado = [(9, 9, 0xff00_00ff), (10, 10, 0xff40_007f), (41, 41, 0xff40_007f), (42, 42, 0xff00_00ff)];
    paso("2D: mezclar", Que2d::Mezclar { alfa: 255 }, Some((&a, zona(0, 0, 32))), (&otra, zona(10, 10, 32)), &mezclado);
    let mut suelto = true;
    for n in 0..2 {
        if let Err(f) = m.soltar_bufer(b, BUFER - n) {
            lista.push((String::from("soltar la memoria de la prueba"), Err(f)));
            suelto = false;
        }
    }
    if suelto {
        b.vram.liberar(memoria, LARGO * 2);
    }
    lista
}

/// Un cuadro entero en un espacio de cliente.
pub fn probar_dibujo(m: &mut Motores, b: &mut Base<'_>) -> Resultados {
    let nombre = |t: &str| String::from(t);
    let id = match m.abrir_cliente(b) {
        Ok(id) => id,
        Err(f) => return alloc::vec![(nombre("abrir un espacio"), Err(f))],
    };
    // Destino, profundidad y vértices.
    let total = LARGO * 3;
    let mut lista = Vec::new();
    match b.vram.reservar(total, LARGO) {
        Ok(memoria) => {
            let r = dibujar(m, b, id, memoria, total);
            lista.push((nombre("dos caras con profundidad"), r));
            // Lo que no está en su espacio no se dibuja.
            let ajeno = Superficie { direccion: INICIO_CLIENTE + total, ancho: LADO, alto: LADO, paso: PASO, formato: FormatoPixel::Argb8888 };
            let cuadro = Cuadro { destino: ajeno, profundidad: None, limpiar: Some([0.0; 4]), limpiar_z: None, dibujos: Vec::new() };
            let r = match m.dibujar(b, id, &cuadro, &|_, _, _| Ok(())) {
                Ok(_) => Err(Fallo::protocolo("aceptó un destino que no está en el espacio")),
                Err(f) => Ok(f.texto),
            };
            lista.push((nombre("rechaza memoria ajena"), r));
            let cierre = m.cerrar_cliente(b, id);
            if cierre.is_ok() {
                b.vram.liberar(memoria, total);
            }
            lista.push((nombre("cerrar el espacio"), cierre.map(|()| nombre("suelto"))));
        }
        Err(f) => {
            lista.push((nombre("memoria para probar"), Err(f)));
            if let Err(f) = m.cerrar_cliente(b, id) {
                lista.push((nombre("cerrar el espacio"), Err(f)));
            }
        }
    }
    lista
}

fn dibujar(m: &mut Motores, b: &mut Base<'_>, id: u32, memoria: u64, total: u64) -> Result<String, Fallo> {
    const ROJO: u32 = 0xffff_0000;
    const VERDE: u32 = 0xff00_ff00;
    let esquina = |x: f32, y: f32, z: f32, color: [f32; 4]| Vertice { posicion: [x, y, z, 1.0], color, textura: [0.0; 2] };
    let (rojo, verde) = ([1.0, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]);
    let vertices = [
        esquina(-1.0, -1.0, 0.25, rojo),
        esquina(1.0, -1.0, 0.25, rojo),
        esquina(-1.0, 1.0, 0.25, rojo),
        esquina(-1.0, -1.0, 0.5, verde),
        esquina(1.0, -1.0, 0.5, verde),
        esquina(-1.0, 1.0, 0.5, verde),
        esquina(1.0, 1.0, 0.5, verde),
    ];
    let indices: [u16; 10] = [0, 1, 2, 3, 4, 5, 5, 4, 6, 0];
    let mut bytes: Vec<u8> = vertices.iter().flat_map(|v| v.palabras()).flat_map(u32::to_le_bytes).collect();
    let largo_vertices = bytes.len() as u64;
    bytes.extend(indices.iter().flat_map(|i| i.to_le_bytes()));
    mmu::limpiar(b.vram, memoria, total)?;
    mmu::volcar(b.vram, memoria + LARGO * 2, &bytes)?;
    m.mapear(b, id, Memoria { bufer: BUFER, fisica: memoria, largo: total, sistema: false }, INICIO_CLIENTE, true)?;

    let en_vertices = INICIO_CLIENTE + LARGO * 2;
    let llamada = |primero: u64, cuenta: u32| {
        let indices = Zona::nueva(en_vertices + largo_vertices + primero * 2, u64::from(cuenta) * 2);
        let mut l = Llamada::nueva(Zona::nueva(en_vertices, largo_vertices), indices, AnchoIndice::Bits16, cuenta, Sombreado::Color);
        l.prueba = Some(Comparacion::Menor);
        l.escribir_z = true;
        l
    };
    let cuadro = Cuadro {
        destino: Superficie { direccion: INICIO_CLIENTE, ancho: LADO, alto: LADO, paso: PASO, formato: FormatoPixel::Argb8888 },
        profundidad: Some(Profundidad { direccion: INICIO_CLIENTE + LARGO }),
        limpiar: Some([0.0, 0.0, 1.0, 1.0]),
        limpiar_z: Some(1.0),
        dibujos: alloc::vec![llamada(0, 3), llamada(3, 6)],
    };
    let t = m.dibujar(b, id, &cuadro, &|_, _, _| Err(Fallo::protocolo("la prueba no usa memoria del sistema")))?;
    m.esperar(b, t, super::PLAZO_US)?;
    // La diagonal pasa justo por centros de píxel: es de la cara de abajo.
    let (mut rojos, mut verdes) = (0u32, 0u32);
    for y in 0..LADO {
        for x in 0..LADO {
            let v = pixel(b.regs, memoria, x, y);
            let espera = if x + y < LADO - 1 { ROJO } else { VERDE };
            if v != espera {
                return Err(Fallo::protocolo(format!("el píxel ({x}, {y}) quedó {v:#010x} y tenía que ser {espera:#010x}")));
            }
            if v == ROJO { rojos += 1 } else { verdes += 1 }
        }
    }
    Ok(format!("{rojos} píxeles rojos y {verdes} verdes, sin huecos"))
}
