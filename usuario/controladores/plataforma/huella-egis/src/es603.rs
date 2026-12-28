//! EgisTec ES603 (1c7a:0603): se desliza el dedo. Registros propios, un
//! sensor de 192 columnas que hay que calibrar y la imagen de 256 de ancho a
//! cuatro bits por punto.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

const ENTRADA: u8 = 0x81;
const SALIDA: u8 = 0x02;
const PLAZO: u32 = 1000;
const CABECERA: usize = 6;

const LEER_REGISTROS: u8 = 0x01;
const ESCRIBIR_REGISTROS: u8 = 0x02;
const LEER_CUADRO: u8 = 0x03;
const LEER_HUELLA: u8 = 0x06;
const BIEN: u8 = 0x01;

const MODO: u8 = 0x02;
const DORMIDO: u8 = 0x30;
const SENSOR: u8 = 0x33;
const HUELLA: u8 = 0x34;
const GANANCIA: u8 = 0xe0;
const VRT: u8 = 0xe1;
const VRB: u8 = 0xe2;
const RELOJ: u8 = 0xe5;
const DESPLAZAMIENTO: u8 = 0xe6;
const RELOJ_QUIETO: u8 = 0x13;
const RELOJ_ACTIVO: u8 = 0x14;

/// 192x4 puntos de cuatro bits.
const CUADRO: usize = 384;
const ANCHO: usize = 256;
const FILA: usize = ANCHO / 2;
const TROZO: usize = 64000;
const FILAS_POR_TROZO: usize = TROZO / FILA;
const VRT_MAXIMO: u8 = 0x3f;
const VRB_MAXIMO: u8 = 0x3a;
const DESPLAZAMIENTO_MAXIMO: u8 = 0x35;
const GANANCIA_INICIAL: u8 = 0x23;
const PASOS_DE_CALIBRACION: u32 = 300;

const ARRANQUE_SENSOR: [(u8, u8); 9] =
    [(MODO, DORMIDO), (0x50, 0x0f), (GANANCIA, 0x04), (VRT, 0x08), (VRB, 0x0d), (RELOJ, RELOJ_ACTIVO),
     (DESPLAZAMIENTO, 0x36), (0xf0, 0x00), (0xf2, 0x00)];
const CLAVE: [(u8, u8); 8] =
    [(0x41, 0x12), (0x42, 0x34), (0x43, 0x56), (0x44, 0x78), (0x45, 0x90), (0x46, 0xab), (0x47, 0xcd), (0x48, 0xef)];
const ARRANQUE: [(u8, u8); 24] = [
    (0x20, 0x00), (0x21, 0x23), (0x22, 0x21), (0x23, 0x20), (0x24, 0x14), (0x25, 0x6a), (0x26, 0x00), (0x27, 0x00),
    (0x28, 0x00), (0x29, 0xc0), (0x2a, 0x50), (0x2b, 0x50), (0x2c, 0x4d), (0x2d, 0x03), (0x2e, 0x06), (0x2f, 0x06),
    (0x30, 0x10), (0x31, 0x02), (0x32, 0x14), (0x33, 0x34), (0x34, 0x01), (0x35, 0x08), (0x36, 0x03), (0x37, 0x21),
];

#[derive(Default)]
pub struct Es603 {
    ganancia: u8,
    desplazamiento: u8,
    vrt: u8,
    vrb: u8,
}

/// Cuántos puntos de un cuadro cumplen.
fn contar(cuadro: &[u8], f: impl Fn(u8) -> bool) -> usize {
    cuadro.iter().flat_map(|&b| [b >> 4, b & 0x0f]).filter(|&p| f(p)).count()
}

fn vacio(cuadro: &[u8], umbral: usize) -> bool {
    cuadro.iter().map(|&b| usize::from(b >> 4) + usize::from(b & 0x0f)).sum::<usize>() < umbral
}

impl Es603 {
    /// Manda un pedido y devuelve la respuesta entera, con su cabecera.
    async fn pedir(&mut self, e: &Enlace, orden: u8, cuerpo: &[u8], largo: usize) -> Result<Vec<u8>, Fallo> {
        let mut m = b"EGIS\x09".to_vec();
        m.push(orden);
        m.extend_from_slice(cuerpo);
        e.escribir(SALIDA, &m)?;
        e.leer(ENTRADA, largo, PLAZO).await
    }

    fn cabecera(r: &[u8]) -> Result<u8, Fallo> {
        match r.get(..CABECERA) {
            Some([b'S', b'I', b'G', b'E', 0x0a, orden]) => Ok(*orden),
            _ => Err(Fallo::protocolo(alloc::format!("respuesta mal formada del ES603: {:02x?}", &r[..r.len().min(8)]))),
        }
    }

    fn comprobar(r: &[u8]) -> Result<(), Fallo> {
        match Self::cabecera(r)? {
            BIEN => Ok(()),
            n => Err(Fallo::protocolo(alloc::format!("el ES603 rechazó una orden ({:#04x})", n))),
        }
    }

    async fn escribir(&mut self, e: &Enlace, registros: &[(u8, u8)]) -> Result<(), Fallo> {
        let mut c = alloc::vec![registros.len() as u8];
        c.extend(registros.iter().flat_map(|&(r, v)| [r, v]));
        let r = self.pedir(e, ESCRIBIR_REGISTROS, &c, CABECERA + 1).await?;
        Self::comprobar(&r)
    }

    async fn leer_registros(&mut self, e: &Enlace, registros: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut c = alloc::vec![registros.len() as u8];
        c.extend_from_slice(registros);
        let n = registros.len();
        let r = self.pedir(e, LEER_REGISTROS, &c, CABECERA + 1 + n).await?;
        Self::comprobar(&r)?;
        r.get(CABECERA..CABECERA + n).map(<[u8]>::to_vec).ok_or_else(|| Fallo::protocolo("el ES603 devolvió pocos registros"))
    }

    async fn cuadro(&mut self, e: &Enlace, gvv: u8, ganancia: u8, vrt: u8, vrb: u8) -> Result<Vec<u8>, Fallo> {
        let r = self.pedir(e, LEER_CUADRO, &[0x01, 192, gvv, ganancia, vrt, vrb], CUADRO).await?;
        if r.len() != CUADRO {
            return Err(Fallo::protocolo("el ES603 mandó un cuadro cortado"));
        }
        Ok(r)
    }

    async fn arrancar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let info = self.leer_registros(e, &[0x70, 0x71, 0x72, 0x73]).await?;
        if info != [0x4a, 0x44, 0x49, 0x31] {
            return Err(Fallo::no_soportado(&alloc::format!("sensor ES603 de otra versión: {:02x?}", info)));
        }
        let r = self.pedir(e, 0x20, &[], 64).await?;
        Self::cabecera(&r)?;
        let r = self.pedir(e, 0x25, &[], 64).await?;
        Self::comprobar(&r)?;
        self.escribir(e, &ARRANQUE_SENSOR).await?;
        self.escribir(e, &CLAVE).await?;
        self.escribir(e, &ARRANQUE).await
    }

    /// Busca el desplazamiento de continua en el que el sensor sin dedo queda
    /// justo sobre el negro, bajando la ganancia si no entra en el rango.
    async fn calibrar_continua(&mut self, e: &Enlace) -> Result<(), Fallo> {
        self.ganancia = GANANCIA_INICIAL;
        let (mut minimo, mut maximo) = (0u8, DESPLAZAMIENTO_MAXIMO);
        for _ in 0..PASOS_DE_CALIBRACION {
            self.desplazamiento = ((u16::from(maximo) + u16::from(minimo)) / 2) as u8;
            self.escribir(e, &[(DESPLAZAMIENTO, self.desplazamiento)]).await?;
            let c = self.cuadro(e, 1, self.ganancia, 0x15, 0x10).await?;
            if vacio(&c[..192], 192) {
                maximo = self.desplazamiento;
            } else {
                minimo = self.desplazamiento;
            }
            if u16::from(minimo) + 1 < u16::from(maximo) {
                continue;
            }
            if maximo < DESPLAZAMIENTO_MAXIMO {
                self.desplazamiento = maximo + 1;
                self.escribir(e, &[(0x21, 0x23), (0x22, 0x21)]).await?;
                self.escribir(e, &[(GANANCIA, self.ganancia)]).await?;
                return self.escribir(e, &[(DESPLAZAMIENTO, self.desplazamiento)]).await;
            }
            self.ganancia = self.ganancia.checked_sub(1).ok_or_else(|| Fallo::protocolo("el ES603 no calibra"))?;
        }
        Err(Fallo::protocolo("el ES603 no calibra"))
    }

    /// Ajusta las dos tensiones de referencia hasta repartir los grises.
    async fn calibrar_referencias(&mut self, e: &Enlace) -> Result<(), Fallo> {
        (self.vrt, self.vrb) = (0x0a, 0x10);
        for _ in 0..PASOS_DE_CALIBRACION {
            self.leer_registros(e, &[GANANCIA]).await?;
            self.leer_registros(e, &[DESPLAZAMIENTO]).await?;
            self.escribir(e, &[(DESPLAZAMIENTO, self.desplazamiento.saturating_sub(1))]).await?;
            let c = self.cuadro(e, 1, self.ganancia, self.vrt, self.vrb).await?;
            let puntos = 2 * CUADRO;
            if contar(&c, |p| p < 8) * 100 > puntos * 95 {
                if self.vrt == 0 || self.vrb == 0 {
                    self.desplazamiento = self.desplazamiento.checked_sub(1).ok_or_else(|| Fallo::protocolo("el ES603 no calibra"))?;
                    (self.vrt, self.vrb) = (0x0a, 0x10);
                } else {
                    (self.vrt, self.vrb) = (self.vrt - 1, self.vrb - 1);
                }
            } else if contar(&c, |p| p == 15) * 100 > puntos * 95 {
                self.desplazamiento = self.desplazamiento.saturating_add(1).min(DESPLAZAMIENTO_MAXIMO);
                (self.vrt, self.vrb) = (0x0a, 0x10);
            } else if contar(&c, |p| p >= 8) * 100 > puntos * 40 && (self.vrt < VRT_MAXIMO || self.vrb < VRB_MAXIMO) {
                if u16::from(self.vrt) + 0x0a >= 2 * u16::from(self.vrb) {
                    self.vrb = self.vrb.saturating_add(1).min(VRB_MAXIMO);
                }
                self.vrt = self.vrt.saturating_add(1).min(VRT_MAXIMO);
            } else {
                break;
            }
        }
        self.escribir(e, &[(DESPLAZAMIENTO, self.desplazamiento)]).await?;
        self.escribir(e, &[(0x26, 0x11), (0x27, 0x00)]).await?;
        self.escribir(e, &[(GANANCIA, self.ganancia), (VRT, self.vrt), (VRB, self.vrb)]).await?;
        self.escribir(e, &[(MODO, DORMIDO)]).await
    }

    async fn esperar_dedo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        self.escribir(e, &[(MODO, DORMIDO)]).await?;
        self.escribir(e, &[(DESPLAZAMIENTO, self.desplazamiento)]).await?;
        self.escribir(e, &[(GANANCIA, self.ganancia), (VRT, self.vrt), (VRB, self.vrb)]).await?;
        self.escribir(e, &[(RELOJ, RELOJ_ACTIVO)]).await?;
        self.escribir(e, &[(0x04, 0x00)]).await?;
        self.escribir(e, &[(MODO, SENSOR)]).await?;
        while vacio(&self.cuadro(e, 0, 0, 0, 0).await?, CUADRO) {
            e.pausa(10).await?;
        }
        Ok(())
    }

    /// Dos trozos seguidos, sin las líneas repetidas del final, que es cuando
    /// el dedo ya no se mueve.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<u8>, Fallo> {
        self.escribir(e, &[(0x10, 0x92)]).await?;
        self.escribir(e, &[(MODO, HUELLA)]).await?;
        let mut puntos = Vec::new();
        let mut filas = 0;
        for vuelta in 0..2 {
            let t = self.pedir(e, LEER_HUELLA, &[0x01, 0xf4, 0x02, 0x01, 0x64], TROZO).await?;
            if t.len() != TROZO {
                return Err(Fallo::protocolo("el ES603 mandó un trozo de imagen cortado"));
            }
            puntos.truncate(filas * FILA);
            puntos.extend_from_slice(&t);
            filas += FILAS_POR_TROZO;
            if vuelta == 0 {
                filas -= 2;
            }
        }
        for _ in 0..2 {
            let patron = (filas - 2) * FILA;
            let mut atras = 2;
            while atras + 2 <= filas && puntos[patron..patron + ANCHO] == puntos[patron - (atras - 2) * FILA..][..ANCHO] {
                atras += 2;
            }
            // Lo último que se comparó ya era distinto.
            filas = filas.saturating_sub(atras - 2).max(2);
        }
        puntos.truncate(filas * FILA);
        Ok(puntos)
    }
}

impl SensorImagen for Es603 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        self.arrancar(e).await?;
        self.calibrar_continua(e).await?;
        self.calibrar_referencias(e).await?;
        Ok(Ficha { nombre: String::from("lector de huella EgisTec ES603"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            self.esperar_dedo(e).await?;
            let puntos = self.pasada(e).await?;
            let alto = puntos.len() / FILA;
            if alto >= ANCHO {
                // Viene en negativo y con la pasada al revés.
                let grises = puntos.chunks_exact(FILA).rev().flat_map(|f| f.iter().flat_map(|&b| [b & 0xf0, b << 4]));
                let mut imagen = Imagen::nueva(ANCHO, alto, grises.collect());
                imagen.invertir();
                return Ok(imagen);
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        if let Err(f) = e.leer(ENTRADA, TROZO, 100).await
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        self.escribir(e, &[(RELOJ, RELOJ_QUIETO), (MODO, DORMIDO)]).await
    }
}
