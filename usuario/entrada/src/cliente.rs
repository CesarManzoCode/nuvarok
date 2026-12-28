//! La vista completa del servicio, para quien la use.

use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer};
use biblioteca as nv;
use controlador::familias::entrada::{Efecto, Vibracion};
use nv::canal::{Adjunto, Mensaje};
use nv::interfaz::Instante;
use nv::{Canal, Error};
use usb::Respuesta;

use crate::red::{AparatoRed, EfectoRed, Orden, VibracionRed};
use crate::{MAX_TEXTO, SIN_RANURA, operacion};

/// Lo que cabe en una respuesta.
const MAX_RESPUESTA: usize = size_of::<Respuesta>() + MAX_TEXTO;

/// Una conexión con el servicio.
#[derive(Debug)]
pub struct Cliente {
    canal: Canal,
    /// Cuánto se espera cada respuesta.
    pub espera: nv::tiempo::Duracion,
}

/// El canal por el que llegan los `red::Evento`.
#[derive(Debug)]
pub struct Sucesos {
    canal: Canal,
}

impl Sucesos {
    /// El siguiente mensaje: un `red::Evento` y lo que le siga.
    pub fn esperar(&self, plazo: Instante) -> Result<Mensaje, Error> {
        self.canal.esperar_mensaje(plazo)
    }

    /// Para esperarlo junto con otras cosas en un puerto.
    pub fn canal(&self) -> &Canal {
        &self.canal
    }
}

fn estado(mensaje: &Mensaje) -> Result<Respuesta, Error> {
    let r = leer::<Respuesta>(&mensaje.datos)?;
    if r.estado != 0 {
        return Err(match nv::interfaz::resultado(i64::from(r.estado)) {
            Ok(_) => Error::FormatoInvalido,
            Err(e) => e,
        });
    }
    Ok(r)
}

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        Cliente { canal, espera: nv::tiempo::Duracion::desde_s(5) }
    }

    fn llamar(&self, orden: &Orden, cuerpo: &[u8], adjunta: Option<&Canal>) -> Result<(Respuesta, Vec<u8>), Error> {
        let plazo = nv::tiempo::plazo_en(self.espera);
        let mut datos = Vec::from(bytes_de(orden));
        datos.extend_from_slice(cuerpo);
        let mensaje = match adjunta {
            Some(c) => self.canal.llamar_con_manijas(&datos, &[Adjunto::igual(c)], plazo)?,
            None => self.canal.llamar_con_capacidad(&datos, &[], MAX_RESPUESTA, 4, plazo)?,
        };
        let r = estado(&mensaje)?;
        let resto = mensaje.datos.get(size_of::<Respuesta>()..).unwrap_or_default().to_vec();
        Ok((r, resto))
    }

    fn orden(operacion: u32, aparato: u32, valor: u32, extra: u32) -> Orden {
        Orden { operacion, aparato, valor, extra, ..Orden::default() }
    }

    /// Los aparatos de entrada que hay.
    pub fn listar(&self) -> Result<Vec<AparatoRed>, Error> {
        let mut lista = Vec::new();
        loop {
            let orden = Orden { operacion: operacion::LISTAR, desde: lista.len() as u32, ..Orden::default() };
            let (r, cuerpo) = self.llamar(&orden, &[], None)?;
            for trozo in cuerpo.chunks_exact(size_of::<AparatoRed>()).take(r.cantidad as usize) {
                lista.push(leer::<AparatoRed>(trozo)?);
            }
            if r.cantidad == 0 || lista.len() >= r.total as usize {
                return Ok(lista);
            }
        }
    }

    /// Se suscribe a lo que diga la máscara (`mascara::*`).
    pub fn sucesos(&self, mascara: u32) -> Result<Sucesos, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let orden = Orden { operacion: operacion::SUCESOS, mascara, ..Orden::default() };
        self.llamar(&orden, &[], Some(&suyo))?;
        Ok(Sucesos { canal: nuestro })
    }

    pub fn vibrar(&self, aparato: u32, vibracion: &Vibracion) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::VIBRAR, aparato, 0, 0), bytes_de(&VibracionRed::from(vibracion)), None).map(drop)
    }

    /// Guarda un efecto y devuelve su ranura; con `ranura`, cambia uno guardado.
    pub fn cargar_efecto(&self, aparato: u32, efecto: &Efecto, ranura: Option<u16>) -> Result<u16, Error> {
        let orden = Self::orden(operacion::CARGAR_EFECTO, aparato, ranura.map_or(SIN_RANURA, u32::from), 0);
        let (r, _) = self.llamar(&orden, bytes_de(&EfectoRed::from(efecto)), None)?;
        u16::try_from(r.total).map_err(|_| Error::FormatoInvalido)
    }

    /// Lo repite `veces` (0 lo para).
    pub fn reproducir_efecto(&self, aparato: u32, ranura: u16, veces: u8) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::REPRODUCIR_EFECTO, aparato, u32::from(ranura), u32::from(veces)), &[], None).map(drop)
    }

    pub fn borrar_efecto(&self, aparato: u32, ranura: u16) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::BORRAR_EFECTO, aparato, u32::from(ranura), 0), &[], None).map(drop)
    }

    /// Fuerza total de los efectos, de 0 a 65535.
    pub fn fijar_ganancia(&self, aparato: u32, ganancia: u16) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::GANANCIA, aparato, u32::from(ganancia), 0), &[], None).map(drop)
    }

    /// `luz::*`.
    pub fn fijar_luces(&self, aparato: u32, luces: u32) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::LUCES, aparato, luces, 0), &[], None).map(drop)
    }

    /// `ajuste::*`.
    pub fn ajustar(&self, aparato: u32, ajuste: u32, valor: u16) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::AJUSTAR, aparato, ajuste, u32::from(valor)), &[], None).map(drop)
    }

    /// Los nombres de las zonas de color del aparato.
    pub fn zonas_de_color(&self, aparato: u32) -> Result<Vec<String>, Error> {
        let (_, cuerpo) = self.llamar(&Self::orden(operacion::ZONAS_DE_COLOR, aparato, 0, 0), &[], None)?;
        Ok(String::from_utf8_lossy(&cuerpo).lines().map(String::from).collect())
    }

    /// Pone de ese color (rojo, verde, azul) una zona de `zonas_de_color`.
    pub fn fijar_color(&self, aparato: u32, zona: u8, color: [u8; 3]) -> Result<(), Error> {
        let extra = u32::from_be_bytes([0, color[0], color[1], color[2]]);
        self.llamar(&Self::orden(operacion::COLOR, aparato, u32::from(zona), extra), &[], None).map(drop)
    }

    /// Si el aparato puede despertar al equipo.
    pub fn permitir_despertar(&self, aparato: u32, si: bool) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::DESPERTAR, aparato, u32::from(si), 0), &[], None).map(drop)
    }

    /// Le da la conexión con `archivos` donde guardar lo que se fije.
    pub fn almacen(&self, archivos: &Canal) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::ALMACEN, 0, 0, 0), &[], Some(archivos)).map(drop)
    }

    /// Cambia un ajuste del servicio (`clave=valor`).
    pub fn configurar(&self, clave_valor: &str) -> Result<(), Error> {
        self.llamar(&Self::orden(operacion::CONFIGURAR, 0, 0, 0), clave_valor.as_bytes(), None).map(drop)
    }

    fn texto(&self, operacion: u32) -> Result<String, Error> {
        let (_, cuerpo) = self.llamar(&Self::orden(operacion, 0, 0, 0), &[], None)?;
        Ok(String::from_utf8_lossy(&cuerpo).into_owned())
    }

    /// Los ajustes vigentes, uno por línea.
    pub fn configuracion(&self) -> Result<String, Error> {
        self.texto(operacion::CONFIGURACION)
    }

    /// Qué controladores y aparatos hay y qué falló.
    pub fn informe(&self) -> Result<String, Error> {
        self.texto(operacion::INFORME)
    }

    /// Abre otra conexión, para dársela a otro programa: sirve para la vista
    /// completa y, envuelta en `usb::Cliente`, para la básica.
    pub fn conectar_canal(&self) -> Result<Canal, Error> {
        let (nuestro, suyo) = Canal::crear()?;
        let orden = Orden { operacion: usb::operacion::CONECTAR, ..Orden::default() };
        self.llamar(&orden, &[], Some(&suyo))?;
        Ok(nuestro)
    }
}
