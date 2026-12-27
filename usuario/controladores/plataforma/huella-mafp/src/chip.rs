//! El protocolo MAFP: paquetes `EF 01 | FFFFFFFF | clase | largo | cuerpo |
//! suma`, con la suma de 16 bits desde la clase. La respuesta trae el
//! resultado y sus datos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use lector_huella::{Donde, Enlace, Ficha, Guardada, Sensor};

const SALIDA: u8 = 0x03;
const ENTRADA: u8 = 0x83;
const AVISO: u8 = 0x82;
const PLAZO: u32 = 5000;
const PLAZO_AVISO: u32 = 30_000;
const PAQUETE: usize = 512;
const CABECERA: usize = 9;
const CLASE_ORDEN: u8 = 0x01;
const CLASE_RESPUESTA: u8 = 0x07;

const TOMAR_IMAGEN: u8 = 0x01;
const RASGOS: u8 = 0x02;
const BUSCAR: u8 = 0x04;
const GUARDAR: u8 = 0x06;
const BORRAR: u8 = 0x0c;
const VACIAR: u8 = 0x0d;
const TABLA: u8 = 0x1f;
const DORMIR: u8 = 0x33;
const SALUDO: u8 = 0x35;
const COMPARAR_CON: u8 = 0x66;
const MAXIMO: u8 = 0x6d;
const AREA_REPETIDA: u8 = 0x6f;
const GUARDAR_DATOS: u8 = 0x86;
const LEER_DATOS: u8 = 0x87;
const ESTADO_INICIAL: u8 = 0x88;

/// Pedidos de control del aparato.
const AVISO_DEDO: u8 = 0x89;
const BOTON: u8 = 0x8b;
const NO_COINCIDE: u8 = 0x8c;

/// Modos de `DORMIR`.
const ESPERAR_AVISO: u8 = 0;
const REVISAR_AVISO: u8 = 1;
const REFRESCAR_AVISO: u8 = 2;

const BIEN: u8 = 0;
const SIN_DEDO: u8 = 2;
const SONDEOS: u32 = 30;
const TOMAS: u8 = 12;
const INTENTOS: u8 = 36;
const BYTES_UID: usize = 128;
const BYTES_TABLA: usize = 32;
const RANGO: u16 = 1000;

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector MAFP mandó una respuesta mal formada: {}", que))
}

fn suma(datos: &[u8]) -> u16 {
    datos.iter().fold(0u16, |s, &b| s.wrapping_add(u16::from(b)))
}

#[derive(Default)]
pub struct Chip {
    lugares: u16,
}

impl Chip {
    /// Manda una orden y devuelve el resultado y los datos que lo siguen.
    async fn orden_en(&mut self, e: &Enlace, orden: u8, datos: &[u8], plazo: u32) -> Result<(u8, Vec<u8>), Fallo> {
        let mut p = alloc::vec![0xef, 0x01, 0xff, 0xff, 0xff, 0xff, CLASE_ORDEN];
        p.extend_from_slice(&((datos.len() + 3) as u16).to_be_bytes());
        p.push(orden);
        p.extend_from_slice(datos);
        let s = suma(&p[6..]);
        p.extend_from_slice(&s.to_be_bytes());
        e.escribir(SALIDA, &p)?;

        let mut r = Vec::new();
        let total = loop {
            let parte = e.leer(ENTRADA, PAQUETE, plazo).await?;
            r.extend_from_slice(&parte);
            if r.len() >= CABECERA {
                if r[0] != 0xef || r[1] != 0x01 || r[6] != CLASE_RESPUESTA {
                    return Err(mal("cabecera"));
                }
                let largo = usize::from(u16::from_be_bytes([r[7], r[8]]));
                if largo < 3 || largo > PAQUETE - CABECERA {
                    return Err(mal("largo"));
                }
                if r.len() >= CABECERA + largo {
                    break CABECERA + largo;
                }
            }
            if parte.is_empty() || r.len() > PAQUETE {
                return Err(mal("cortada"));
            }
        };
        if suma(&r[6..total - 2]) != u16::from_be_bytes([r[total - 2], r[total - 1]]) {
            return Err(mal("suma"));
        }
        Ok((r[CABECERA], r[CABECERA + 1..total - 2].to_vec()))
    }

    async fn orden(&mut self, e: &Enlace, orden: u8, datos: &[u8]) -> Result<(u8, Vec<u8>), Fallo> {
        self.orden_en(e, orden, datos, PLAZO).await
    }

    /// Una orden que tiene que terminar bien.
    async fn exigir(&mut self, e: &Enlace, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let (r, d) = self.orden(e, orden, datos).await?;
        if r != BIEN {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("el lector MAFP rechazó la orden {:#04x} con el resultado {:#04x}", orden, r)));
        }
        Ok(d)
    }

    /// Controles que no todos los equipos tienen: su falta no corta nada.
    fn control(e: &Enlace, pedido: u8, valor: u16) {
        let _ = e.control_entrada(pedido, valor, 0, 1);
    }

    /// Espera a que haya una imagen con dedo, dejando al lector avisar.
    async fn esperar_dedo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::PonerDedo);
        let mut sondeos = 0;
        self.orden(e, DORMIR, &[REVISAR_AVISO]).await?;
        while self.orden(e, TOMAR_IMAGEN, &[]).await?.0 != BIEN {
            sondeos += 1;
            if sondeos > SONDEOS {
                sondeos = 0;
                self.orden(e, DORMIR, &[REFRESCAR_AVISO]).await?;
                continue;
            }
            self.orden(e, DORMIR, &[ESPERAR_AVISO]).await?;
            e.control_entrada(AVISO_DEDO, 1, 0, 1)?;
            let r = e.leer(AVISO, 2, PLAZO_AVISO).await;
            // Cortado o vencido, el aviso se apaga igual.
            Self::control(e, AVISO_DEDO, 0);
            match r {
                Err(f) if f.causa != Causa::PlazoVencido => return Err(f),
                _ => {}
            }
        }
        Ok(())
    }

    async fn esperar_sin_dedo(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.suceso(SucesoHuella::QuitarDedo);
        while self.orden(e, TOMAR_IMAGEN, &[]).await?.0 != SIN_DEDO {
            e.pausa(30).await?;
        }
        Ok(())
    }

    /// Los lugares ocupados, del menor al mayor.
    async fn ocupados(&mut self, e: &Enlace) -> Result<Vec<u16>, Fallo> {
        let t = self.exigir(e, TABLA, &[0]).await?;
        let t = t.get(..BYTES_TABLA).ok_or_else(|| mal("tabla"))?;
        Ok((0..(BYTES_TABLA * 8) as u16).filter(|&i| t[usize::from(i / 8)] >> (i % 8) & 1 == 1).collect())
    }

    /// El rótulo de un lugar, si es de los escritos como huella.
    async fn rotulo(&mut self, e: &Enlace, lugar: u16) -> Result<Option<Vec<u8>>, Fallo> {
        let (r, d) = self.orden(e, LEER_DATOS, &lugar.to_be_bytes()).await?;
        if r != BIEN {
            return Ok(None);
        }
        let d = d.get(..BYTES_UID).ok_or_else(|| mal("rótulo"))?;
        let fin = d.iter().position(|&b| b == 0).unwrap_or(d.len());
        Ok(d[..fin].starts_with(b"FP").then(|| d[..fin].to_vec()))
    }

    fn guardada(lugar: u16, rotulo: &[u8]) -> Guardada {
        let texto = String::from_utf8_lossy(rotulo);
        let nombre = String::from(texto.split_once('#').map_or(&*texto, |(_, n)| n));
        let mut datos = lugar.to_be_bytes().to_vec();
        datos.extend_from_slice(rotulo);
        Guardada { nombre, datos }
    }

    /// El lugar de una huella guardada, si el lector la sigue teniendo igual.
    async fn lugar_de(&mut self, e: &Enlace, g: &Guardada) -> Result<Option<u16>, Fallo> {
        let Some(&[alto, bajo]) = g.datos.get(..2) else { return Ok(None) };
        let lugar = u16::from_be_bytes([alto, bajo]);
        Ok((self.rotulo(e, lugar).await?.as_deref() == g.datos.get(2..)).then_some(lugar))
    }
}

impl Sensor for Chip {
    const DONDE: Donde = Donde::Chip;

    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        // Restos de una orden anterior.
        let _ = e.leer(ENTRADA, PAQUETE, 100).await;
        let saludo = self.exigir(e, SALUDO, &[]).await?;
        if !saludo.starts_with(b"MA") {
            return Err(mal("saludo"));
        }
        // No todos contestan el estado inicial.
        let _ = self.orden_en(e, ESTADO_INICIAL, &[], 200).await;
        let d = self.exigir(e, MAXIMO, &[]).await?;
        let d = d.get(..2).ok_or_else(|| mal("máximo"))?;
        self.lugares = u16::from_be_bytes([d[0], d[1]]).min((BYTES_TABLA * 8) as u16);
        if self.lugares == 0 {
            return Err(mal("sin lugares"));
        }
        Ok(Ficha {
            nombre: String::from("lector de huella MicroarrayTech"),
            capacidad: self.lugares,
            detalle: String::new(),
        })
    }

    async fn listar(&mut self, e: &Enlace) -> Result<Vec<Guardada>, Fallo> {
        let mut v = Vec::new();
        for lugar in self.ocupados(e).await? {
            if let Some(r) = self.rotulo(e, lugar).await? {
                v.push(Self::guardada(lugar, &r));
            }
        }
        Ok(v)
    }

    async fn inscribir(&mut self, e: &Enlace, nombre: &str) -> Result<Guardada, Fallo> {
        let ocupados = self.ocupados(e).await?;
        let lugar = (0..self.lugares).find(|i| !ocupados.contains(i));
        let lugar = lugar.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el lector no tiene lugar para otra huella"))?;
        let mut azar = [0u8; 4];
        azar_obtener(&mut azar).map_err(|x| Fallo::sistema("AzarObtener", x))?;
        let mut rotulo = format!("FP-{:08x}#{}", u32::from_le_bytes(azar), nombre).into_bytes();
        rotulo.truncate(BYTES_UID - 1);

        Self::control(e, BOTON, 1);
        let (mut hechas, mut malas) = (0, 0);
        while hechas < TOMAS {
            self.esperar_dedo(e).await?;
            let mut buena = self.orden(e, RASGOS, &[hechas + 1]).await?.0 == BIEN;
            // En las tres últimas se piden zonas nuevas del dedo.
            if buena && TOMAS - hechas <= 3 {
                let (r, d) = self.orden(e, AREA_REPETIDA, &[]).await?;
                buena = r == BIEN && d.first().is_none_or(|&x| x == BIEN);
                if !buena {
                    e.suceso(SucesoHuella::Repetir(String::from("apoye otra parte del dedo")));
                }
            } else if !buena {
                e.suceso(SucesoHuella::Repetir(String::from("apoye el dedo de nuevo")));
            }
            if buena {
                let mut buscar = alloc::vec![1, 0, 0];
                buscar.extend_from_slice(&RANGO.to_be_bytes());
                let (r, d) = self.orden(e, BUSCAR, &buscar).await?;
                if r == BIEN
                    && let Some(&[alto, bajo]) = d.get(..2)
                    && self.rotulo(e, u16::from_be_bytes([alto, bajo])).await?.is_some()
                {
                    return Err(Fallo::nuevo(Causa::Rechazado, "ese dedo ya está inscrito"));
                }
                hechas += 1;
                e.suceso(SucesoHuella::Progreso { hechas, total: TOMAS });
            } else {
                malas += 1;
                if malas >= INTENTOS {
                    return Err(Fallo::nuevo(Causa::Rechazado, "el lector rechaza demasiadas tomas"));
                }
            }
            self.esperar_sin_dedo(e).await?;
        }

        let mut datos = lugar.to_be_bytes().to_vec();
        datos.extend_from_slice(&rotulo);
        datos.resize(2 + BYTES_UID, 0);
        self.exigir(e, GUARDAR_DATOS, &datos).await?;
        let mut guardar = alloc::vec![1];
        guardar.extend_from_slice(&lugar.to_be_bytes());
        if let Err(f) = self.exigir(e, GUARDAR, &guardar).await {
            // El rótulo no queda sin su plantilla.
            let mut vacio = lugar.to_be_bytes().to_vec();
            vacio.resize(2 + BYTES_UID, 0);
            self.exigir(e, GUARDAR_DATOS, &vacio).await?;
            return Err(f);
        }
        Self::control(e, BOTON, 0);
        Ok(Self::guardada(lugar, &rotulo))
    }

    async fn identificar(&mut self, e: &Enlace, candidatas: &[Guardada]) -> Result<Option<usize>, Fallo> {
        Self::control(e, BOTON, 1);
        loop {
            self.esperar_dedo(e).await?;
            if self.orden(e, RASGOS, &[1]).await?.0 == BIEN {
                break;
            }
            e.suceso(SucesoHuella::Repetir(String::from("apoye el dedo de nuevo")));
            self.esperar_sin_dedo(e).await?;
        }
        let mut hallada = None;
        for (i, c) in candidatas.iter().enumerate() {
            let Some(lugar) = self.lugar_de(e, c).await? else { continue };
            if self.orden(e, COMPARAR_CON, &lugar.to_be_bytes()).await?.0 == BIEN {
                hallada = Some(i);
                break;
            }
        }
        if hallada.is_none() {
            Self::control(e, NO_COINCIDE, 0);
        }
        Self::control(e, BOTON, 0);
        Ok(hallada)
    }

    async fn borrar(&mut self, e: &Enlace, g: &Guardada) -> Result<(), Fallo> {
        let lugar = self.lugar_de(e, g).await?;
        let lugar = lugar.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "el lector no tiene esa huella"))?;
        let mut vacio = lugar.to_be_bytes().to_vec();
        vacio.resize(2 + BYTES_UID, 0);
        self.exigir(e, GUARDAR_DATOS, &vacio).await?;
        let mut d = lugar.to_be_bytes().to_vec();
        d.extend_from_slice(&1u16.to_be_bytes());
        self.exigir(e, BORRAR, &d).await.map(drop)
    }

    async fn borrar_todas(&mut self, e: &Enlace, _hay: &[Guardada]) -> Result<(), Fallo> {
        self.exigir(e, VACIAR, &[]).await.map(drop)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::control(e, AVISO_DEDO, 0);
        Self::control(e, BOTON, 0);
        // La respuesta de lo cortado puede estar en camino.
        let _ = e.leer(ENTRADA, PAQUETE, 100).await;
        self.orden(e, DORMIR, &[ESPERAR_AVISO]).await.map(drop)
    }
}
