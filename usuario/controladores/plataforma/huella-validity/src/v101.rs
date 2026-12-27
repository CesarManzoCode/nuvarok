//! VFS101 (deslizar): órdenes numeradas y líneas de 292 bytes con 200 puntos.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

const SALIDA: u8 = 0x01;
const CONTROL: u8 = 0x81;
const DATOS: u8 = 0x82;
const PLAZO: u32 = 100;
const LINEA: usize = 292;
const BLOQUE: usize = 16 * LINEA;
const LINEAS_MAXIMAS: usize = 5000;
const ANCHO: usize = 200;
const PRIMER_PUNTO: usize = 6;
const ALTO_MINIMO: usize = 200;
const ALTO_MAXIMO: usize = 1023;
/// Lo que pasa de este nivel es fondo.
const NIVEL_FONDO: u8 = 144;
/// Niveles de línea que marcan dónde empieza y acaba el dedo, y cuántas
/// seguidas hacen falta.
const NIVEL_EMPIEZA: u16 = 768;
const NIVEL_ACABA: u16 = 64;
const LINEAS_SEGUIDAS: u32 = 4;
const CONTRASTE_BUSCADO: i32 = 128;

const PARAMETRO: u8 = 0x05;
const TOMAR: u8 = 0x03;
const ABORTAR: u8 = 0x0e;
const ESCRIBIR: u8 = 0x13;
const ESTADO_DEDO: u8 = 0x16;
const REGISTRO_EXPOSICION: u32 = 0xff_500e;
const REGISTRO_CONTRASTE: u32 = 0xff_5038;
const EXPOSICION: u16 = 0x21c0;
const PAR_VELOCIDAD: u16 = 0x0062;
const PAR_CONTRASTE: u16 = 0x0077;
/// Parámetros fijos de la preparación.
const PARAMETROS: [(u16, u16); 7] =
    [(0x000e, 0x0001), (0x0011, 0x0008), (0x0076, 0x0012), (0x0078, 0x2230), (0x0057, 0x0096), (0x005e, 0x0064), (0x005f, 0x00c8)];

pub struct V101 {
    numero: u16,
}

impl Default for V101 {
    fn default() -> V101 {
        V101 { numero: u16::MAX }
    }
}

impl V101 {
    /// Una orden: su código y sus argumentos tras `número | 00 00`.
    async fn orden(&mut self, e: &Enlace, codigo: u8, argumentos: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.numero = self.numero.wrapping_add(1);
        let mut o = self.numero.to_le_bytes().to_vec();
        o.extend_from_slice(&[0, 0, codigo, 0]);
        o.extend_from_slice(argumentos);
        e.escribir(SALIDA, &o)?;
        let r = e.leer(CONTROL, 15, PLAZO).await?;
        if r.get(..2) != Some(&self.numero.to_le_bytes()[..]) {
            return Err(Fallo::protocolo("el VFS101 contestó a otra orden"));
        }
        Ok(r)
    }

    async fn parametro(&mut self, e: &Enlace, cual: u16, valor: u16) -> Result<(), Fallo> {
        let [a, b] = cual.to_le_bytes();
        let [c, d] = valor.to_le_bytes();
        self.orden(e, PARAMETRO, &[a, b, c, d]).await.map(drop)
    }

    async fn escribir(&mut self, e: &Enlace, registro: u32, valor: u32, largo: u8) -> Result<(), Fallo> {
        let mut a = registro.to_le_bytes().to_vec();
        a.extend_from_slice(&valor.to_le_bytes());
        a.push(largo);
        self.orden(e, ESCRIBIR, &a).await.map(drop)
    }

    async fn pedir(&mut self, e: &Enlace, lineas: u16, tipo: u8) -> Result<(), Fallo> {
        let [a, b] = lineas.to_le_bytes();
        // `tipo` 0 pide las líneas guardadas; 1, las del dedo que pase.
        self.orden(e, TOMAR, &[a, b, tipo, 1 - tipo, 0, 0, tipo, 1]).await.map(drop)
    }

    /// Las líneas que el sensor tenga; un plazo vencido las da por acabadas.
    async fn cargar(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        let mut d = Vec::new();
        while d.len() + BLOQUE <= LINEAS_MAXIMAS * LINEA {
            match e.leer(DATOS, BLOQUE, PLAZO).await {
                Ok(v) => {
                    let entero = v.len() == BLOQUE;
                    d.extend_from_slice(&v);
                    if !entero {
                        break;
                    }
                }
                Err(f) if f.causa == Causa::PlazoVencido => break,
                Err(f) => return Err(f),
            }
        }
        d.truncate(d.len() / LINEA * LINEA);
        Ok(d)
    }

    /// Deja el sensor sin líneas guardadas.
    async fn limpiar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        for _ in 0..10 {
            self.pedir(e, 10, 0).await?;
            if self.cargar(e).await?.len() == 10 * LINEA {
                return Ok(());
            }
            e.pausa(100).await?;
        }
        Err(Fallo::plazo("el VFS101 no quedó listo"))
    }

    async fn hay_dedo(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        let r = self.orden(e, ESTADO_DEDO, &[]).await?;
        match r.get(0x0a) {
            Some(0 | 1) => Ok(false),
            Some(2..=6) => Ok(true),
            estado => Err(Fallo::protocolo(alloc::format!("el VFS101 dio un estado de dedo desconocido: {:?}", estado))),
        }
    }

    /// El tramo con dedo de lo cargado.
    fn recortar(d: &[u8]) -> Option<Imagen> {
        let lineas = d.len() / LINEA;
        let ultima = lineas.checked_sub(1)?;
        let (mut cuenta, mut arriba, mut abajo) = (0, ultima, 0);
        for y in (0..=ultima).rev() {
            let l = &d[y * LINEA..][..LINEA];
            let nivel = u16::from_le_bytes([l[282], l[283]]);
            if nivel >= NIVEL_EMPIEZA && arriba == ultima {
                if cuenta < LINEAS_SEGUIDAS {
                    cuenta += 1;
                } else {
                    arriba = (y + LINEAS_SEGUIDAS as usize).min(ultima);
                    cuenta = 0;
                }
            } else if (nivel < NIVEL_ACABA || nivel == u16::MAX) && arriba != ultima {
                if cuenta < LINEAS_SEGUIDAS {
                    cuenta += 1;
                } else {
                    abajo = y + LINEAS_SEGUIDAS as usize + 1;
                    break;
                }
            } else {
                cuenta = 0;
            }
        }
        let alto = (arriba + 1).saturating_sub(abajo).min(ALTO_MAXIMO);
        if alto < ALTO_MINIMO {
            return None;
        }
        // El sensor las da de abajo arriba.
        let puntos: Vec<u8> = d
            .chunks_exact(LINEA)
            .skip(abajo)
            .take(alto)
            .rev()
            .flat_map(|l| l[PRIMER_PUNTO..PRIMER_PUNTO + ANCHO].iter().map(|&p| if p > NIVEL_FONDO { 255 } else { p }))
            .collect();
        Some(Imagen::nueva(ANCHO, alto, puntos))
    }

    /// Prueba contrastes y deja el que mejor separa.
    async fn ajustar(&mut self, e: &Enlace) -> Result<u8, Fallo> {
        let (mut contraste, mut mejor, mut mejor_nivel) = (15u8, 15u8, -1i32);
        self.escribir(e, REGISTRO_EXPOSICION, 0x4000, 2).await?;
        for _ in 1..12 {
            self.escribir(e, REGISTRO_CONTRASTE, u32::from(contraste), 1).await?;
            self.pedir(e, 10, 0).await?;
            let d = self.cargar(e).await?;
            let lineas = (d.len() / LINEA) as i32;
            if lineas > 0 {
                let nivel = d.chunks_exact(LINEA).map(|l| i32::from(l[5]) - i32::from(l[4])).sum::<i32>() / lineas;
                if nivel >= 16 && (nivel - CONTRASTE_BUSCADO).abs() < (mejor_nivel - CONTRASTE_BUSCADO).abs() {
                    (mejor, mejor_nivel) = (contraste, nivel);
                }
            }
            if contraste <= 6 {
                break;
            }
            contraste -= 1;
        }
        Ok(mejor)
    }
}

impl SensorImagen for V101 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        self.numero = u16::MAX;
        // Lo que haya quedado de antes.
        let _ = e.leer(CONTROL, 15, PLAZO).await;
        self.orden(e, ABORTAR, &[]).await?;
        self.cargar(e).await?;
        self.limpiar(e).await?;
        for _ in 0..3 {
            if !self.hay_dedo(e).await? {
                break;
            }
            e.suceso(SucesoHuella::QuitarDedo);
            e.pausa(250).await?;
            self.pedir(e, LINEAS_MAXIMAS as u16, 1).await?;
            self.cargar(e).await?;
        }
        for (p, v) in PARAMETROS {
            self.parametro(e, p, v).await?;
        }
        self.parametro(e, PAR_CONTRASTE, 10).await?;
        self.parametro(e, PAR_VELOCIDAD, 32).await?;
        let contraste = self.ajustar(e).await?;
        self.escribir(e, REGISTRO_EXPOSICION, u32::from(EXPOSICION), 2).await?;
        self.escribir(e, REGISTRO_CONTRASTE, u32::from(contraste), 1).await?;
        self.parametro(e, PAR_CONTRASTE, u16::from(contraste)).await?;
        self.parametro(e, PAR_VELOCIDAD, 1).await?;
        Ok(Ficha {
            nombre: String::from("lector de huella Validity VFS101"),
            capacidad: 0,
            detalle: alloc::format!("deslizar, contraste {}", contraste),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            self.pedir(e, LINEAS_MAXIMAS as u16, 1).await?;
            e.pausa(50).await?;
            while !self.hay_dedo(e).await? {
                e.pausa(50).await?;
            }
            let imagen = Self::recortar(&self.cargar(e).await?);
            if imagen.is_none() {
                // Hasta que el dedo se vaya, se sigue vaciando.
                while self.hay_dedo(e).await? {
                    e.pausa(250).await?;
                    self.pedir(e, LINEAS_MAXIMAS as u16, 1).await?;
                    self.cargar(e).await?;
                }
            }
            self.orden(e, ABORTAR, &[]).await?;
            self.cargar(e).await?;
            self.limpiar(e).await?;
            match imagen {
                Some(im) => return Ok(im),
                None => {
                    e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
                    e.suceso(SucesoHuella::PonerDedo);
                }
            }
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(CONTROL, 15, PLAZO).await;
        self.orden(e, ABORTAR, &[]).await?;
        self.cargar(e).await.map(drop)
    }
}
