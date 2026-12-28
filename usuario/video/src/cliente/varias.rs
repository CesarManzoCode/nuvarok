//! Varias gráficas y varias pantallas, desde el cliente.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;

use administrador::{bytes_de, leer, texto};
use biblioteca as nv;
use nv::tiempo::Duracion;
use nv::{Error, Memoria};

use super::{Cliente, ErrorVideo, Res, Superficie};
use crate::interfaz::{CambioPantalla, Modo};
use crate::protocolo::cambio_red::{self, EnGrafica};
pub use crate::protocolo::varias::EventoPantalla;
use crate::protocolo::varias::{AjustesGrafica, CodecRed, CuerpoCodec, CuerpoCodificar, GraficaRed, MedidaRed, PantallaRed, medida, puede};
use crate::protocolo::{CuerpoCopia, EventoVideo, ModoRed, Rectangulo, evento as eventos, operacion};

/// Un evento de cualquier clase con todos sus datos.
pub(super) fn evento(datos: &[u8]) -> Result<EventoPantalla, Error> {
    let e = leer::<EventoVideo>(datos)?;
    if e.tipo & eventos::DE_PANTALLA != 0 {
        return leer::<EventoPantalla>(datos);
    }
    // En `CONEXION` y `RECUPERADO` el dato es `a`: queda en `conector`.
    Ok(EventoPantalla { tipo: e.tipo, grafica: u32::MAX, conector: e.a, dato: e.b, ..EventoPantalla::default() })
}

impl GraficaRed {
    pub fn nombre(&self) -> &str {
        texto(self.nombre.as_flattened())
    }

    pub fn aparato(&self) -> &str {
        texto(&self.aparato)
    }

    pub fn puede(&self, que: u32) -> bool {
        self.puede & que != 0
    }
}

impl PantallaRed {
    pub fn nombre(&self) -> &str {
        texto(&self.nombre)
    }

    pub fn es(&self, que: u32) -> bool {
        self.es & que != 0
    }
}

/// Lo que mide una gráfica: `medida::*`, nombre y valor.
pub struct Medidas(pub Vec<(u32, String, i32)>);

impl Medidas {
    /// La temperatura más alta, en milésimas de grado.
    pub fn temperatura(&self) -> Option<i32> {
        self.0.iter().filter(|m| m.0 == medida::TEMPERATURA).map(|m| m.2).max()
    }

    pub fn potencia_mw(&self) -> Option<i32> {
        self.0.iter().find(|m| m.0 == medida::POTENCIA).map(|m| m.2)
    }
}

impl Cliente {
    pub fn graficas(&self) -> Res<Vec<GraficaRed>> {
        Self::lista(&self.llamar(operacion::GRAFICAS, 0, 0, 0, &[], None)?)
    }

    /// Los conectores de todas las gráficas en marcha.
    pub fn pantallas(&self) -> Res<Vec<PantallaRed>> {
        Self::lista(&self.llamar(operacion::PANTALLAS, 0, 0, 0, &[], None)?)
    }

    pub fn edid_de(&self, grafica: u32, conector: u32) -> Res<Vec<u8>> {
        Ok(self.llamar(operacion::EDID_DE, conector, u64::from(grafica), 0, &[], None)?.datos)
    }

    pub fn modos_de(&self, grafica: u32, conector: u32) -> Res<Vec<Modo>> {
        let c = self.llamar(operacion::MODOS_DE, conector, u64::from(grafica), 0, &[], None)?;
        Ok(Self::lista::<ModoRed>(&c)?.iter().map(Modo::from).collect())
    }

    fn mandar_cambio(&self, cambios: &[(u32, CambioPantalla)], cuando: u32, marca: u64, solo_comprobar: bool) -> Res<()> {
        let lista: Vec<EnGrafica> =
            cambios.iter().map(|(grafica, cambio)| EnGrafica { grafica: *grafica, cambio: cambio.clone() }).collect();
        let cuerpo: Vec<u8> = cambio_red::codificar(&lista).iter().flat_map(|p| p.to_le_bytes()).collect();
        self.llamar(operacion::CAMBIAR, cuando, marca, u64::from(solo_comprobar), &cuerpo, None).map(|_| ())
    }

    /// Cambia varias pantallas (gráfica y cambio) a la vez: entran todas o
    /// ninguna. Donde el cambio lleva un búfer va el número de una superficie de
    /// la misma gráfica. `cuando` es de `varias::cuando`.
    pub fn cambiar(&self, cambios: &[(u32, CambioPantalla)], cuando: u32, marca: u64) -> Res<()> {
        self.mandar_cambio(cambios, cuando, marca, false)
    }

    /// Si ese cambio se podría hacer, sin hacerlo.
    pub fn comprobar(&self, cambios: &[(u32, CambioPantalla)]) -> Res<()> {
        self.mandar_cambio(cambios, 0, 0, true)
    }

    pub fn mover_cursor_de(&self, grafica: u32, conector: u32, x: i32, y: i32) -> Res<()> {
        let punto = u64::from(x as u32) | u64::from(y as u32) << 32;
        self.simple(operacion::MOVER_CURSOR_DE, conector, u64::from(grafica), punto).map(|_| ())
    }

    /// Pide `evento::CUADRO` de una pantalla.
    pub fn avisar_cuadros(&self, grafica: u32, conector: u32, si: bool) -> Res<()> {
        self.simple(operacion::VSYNC_DE, conector, u64::from(grafica), u64::from(si)).map(|_| ())
    }

    /// El brillo de un panel, de 0 a 65535.
    pub fn brillo(&self, grafica: u32, conector: u32) -> Res<u16> {
        Ok(self.simple(operacion::BRILLO, conector, u64::from(grafica), u64::MAX)?.valor as u16)
    }

    pub fn fijar_brillo(&self, grafica: u32, conector: u32, brillo: u16) -> Res<u16> {
        Ok(self.simple(operacion::BRILLO, conector, u64::from(grafica), u64::from(brillo))?.valor as u16)
    }

    /// Con qué gráfica trabaja esta conexión: sus superficies, su espacio, sus
    /// trabajos y sus códecs.
    pub fn trabajar_en(&self, grafica: u32) -> Res<()> {
        self.simple(operacion::TRABAJAR_EN, grafica, 0, 0).map(|_| ())
    }

    /// Una superficie en una gráfica que no es la de la conexión.
    pub fn crear_superficie_en(&self, grafica: u32, ancho: u32, alto: u32, formato: u32, sistema: bool) -> Res<Superficie> {
        self.crear_superficie_con(grafica.wrapping_add(1), ancho, alto, formato, sistema)
    }

    /// La memoria de una superficie propia, vista por otra gráfica.
    pub fn importar(&self, superficie: u32, grafica: u32) -> Res<Superficie> {
        let c = self.llamar(operacion::IMPORTAR, superficie, u64::from(grafica), 0, &[], None)?;
        self.recibir_superficie(c)
    }

    pub fn medidas(&self, grafica: u32) -> Res<Medidas> {
        let c = self.llamar(operacion::MEDIDAS, grafica, 0, 0, &[], None)?;
        let lista = Self::lista::<MedidaRed>(&c)?;
        Ok(Medidas(lista.iter().map(|m| (m.clase, String::from(texto(&m.nombre)), m.valor)).collect()))
    }

    /// `perfil` es de `varias::perfil`.
    pub fn fijar_perfil(&self, grafica: u32, perfil: u64) -> Res<()> {
        self.simple(operacion::PERFIL, grafica, perfil, 0).map(|_| ())
    }

    /// Fija ventilador, consumo y relojes de las gráficas; pide una conexión
    /// con mando. Devuelve lo que alguna no pudo.
    pub fn ajustar_graficas(&self, ajustes: &AjustesGrafica) -> Res<Vec<String>> {
        let cuerpo: Vec<u8> = ajustes.palabras().iter().flat_map(|p| p.to_le_bytes()).collect();
        let c = self.llamar(operacion::AJUSTAR_GRAFICAS, 0, 0, 0, &cuerpo, None)?;
        Ok(String::from_utf8_lossy(&c.datos).lines().map(String::from).collect())
    }

    pub fn reiniciar(&self, grafica: u32) -> Res<()> {
        self.simple(operacion::REINICIAR, grafica, 0, 0).map(|_| ())
    }

    /// Enciende o apaga una gráfica que no es la principal. Encender vuelve
    /// enseguida: `evento::GRAFICAS` dice cuándo está en marcha.
    pub fn corriente(&self, grafica: u32, encender: bool) -> Res<()> {
        self.simple(operacion::CORRIENTE, grafica, u64::from(encender), 0).map(|_| ())
    }

    /// Cuál es la principal; `None`, la que elija el servicio.
    pub fn elegir_principal(&self, grafica: Option<u32>) -> Res<()> {
        self.simple(operacion::PRINCIPAL, grafica.unwrap_or(u32::MAX), 0, 0).map(|_| ())
    }

    // --- Video comprimido (con lo que se arma `codec`) -------------------------------------

    pub fn codecs(&self) -> Res<Vec<CodecRed>> {
        Self::lista(&self.llamar(operacion::CODECS, 0, 0, 0, &[], None)?)
    }

    pub fn abrir_codec(&self, cuerpo: &CuerpoCodec, cinta: &Memoria) -> Res<u32> {
        Ok(self.llamar(operacion::ABRIR_CODEC, 0, 0, 0, bytes_de(cuerpo), Some(cinta.manija()))?.respuesta.valor as u32)
    }

    pub fn cerrar_codec(&self, codec: u32) -> Res<()> {
        self.simple(operacion::CERRAR_CODEC, codec, 0, 0).map(|_| ())
    }

    /// Decodifica `bytes` de la cinta en `destino`; devuelve el trabajo.
    pub fn decodificar(&self, codec: u32, desde: u64, bytes: u64, destino: u32, referencias: &[u32]) -> Res<u64> {
        let mut cuerpo = Vec::with_capacity((referencias.len() + 1) * size_of::<u32>());
        cuerpo.extend_from_slice(&destino.to_le_bytes());
        referencias.iter().for_each(|r| cuerpo.extend_from_slice(&r.to_le_bytes()));
        Ok(self.llamar(operacion::DECODIFICAR, codec, desde, bytes, &cuerpo, None)?.respuesta.a)
    }

    pub fn codificar(&self, codec: u32, cuerpo: &CuerpoCodificar) -> Res<u64> {
        Ok(self.llamar(operacion::CODIFICAR, codec, 0, 0, bytes_de(cuerpo), None)?.respuesta.a)
    }

    /// Deja en la cinta, desde `en`, lo que codificó un trabajo: cuántos bytes y
    /// si es un cuadro clave. Un trabajo se toma una vez.
    pub fn tomar_codificado(&self, codec: u32, trabajo: u64, en: u64) -> Res<(u64, bool)> {
        let r = self.simple(operacion::TOMAR_CODIFICADO, codec, trabajo, en)?;
        Ok((r.valor, r.a != 0))
    }
}

/// Cuánto se espera a que una gráfica copie un cuadro.
const PLAZO_COPIA: Duracion = Duracion::desde_s(1);

enum Paso {
    /// La que muestra lee la memoria de la que dibuja.
    Misma(Superficie),
    /// La que dibuja lo deja en `sistema` (si no dibujó ahí) y la que muestra lo
    /// lee por `vista`, que es esa misma memoria, y lo copia a `destino`.
    Pasa { sistema: Option<Superficie>, vista: Superficie, destino: Superficie },
    /// Se copia: la gráfica que dibuja la deja en `sistema`, si sabe, y de ahí
    /// el procesador la pasa a `destino`.
    Copia { sistema: Option<Superficie>, destino: Superficie },
}

/// Lleva los cuadros que dibuja una gráfica a otra que los muestra. Usa la
/// misma memoria si la que muestra sabe mostrarla; si solo sabe leerla, la copia
/// ella a la suya; y si no, la copia el procesador.
pub struct Puente {
    /// Donde se dibuja, en la gráfica que dibuja.
    pub origen: Superficie,
    dibuja: u32,
    muestra: u32,
    paso: Paso,
}

impl Puente {
    pub fn nuevo(cliente: &Cliente, dibuja: u32, muestra: u32, ancho: u32, alto: u32, formato: u32) -> Res<Puente> {
        let graficas = cliente.graficas()?;
        let ver = |id: u32| {
            graficas.iter().find(|g| g.id == id).ok_or_else(|| ErrorVideo {
                error: Error::NoEncontrado,
                texto: format!("no hay ninguna gráfica {}", id),
            })
        };
        let (quien_dibuja, quien_muestra) = (ver(dibuja)?, ver(muestra)?);
        // Compartida tiene que estar donde las dos lleguen: en memoria del sistema.
        if quien_muestra.puede(puede::IMPORTA) && quien_muestra.puede(puede::MUESTRA_SISTEMA) {
            let origen = cliente.crear_superficie_en(dibuja, ancho, alto, formato, true)?;
            match cliente.importar(origen.id(), muestra) {
                Ok(vista) => return Ok(Puente { origen, dibuja, muestra, paso: Paso::Misma(vista) }),
                // No admite esa forma o esa memoria: se copia.
                Err(_) => cliente.destruir(origen)?,
            }
        }
        let destino = cliente.crear_superficie_en(muestra, ancho, alto, formato, false)?;
        let copia_en = |g: &GraficaRed| g.operaciones & controlador::familias::video::operaciones::COPIAR != 0;
        let copia = copia_en(quien_dibuja);
        // Sin motor de copias se dibuja directo en memoria del sistema, que el
        // procesador sí lee rápido.
        let origen = cliente.crear_superficie_en(dibuja, ancho, alto, formato, !copia)?;
        let sistema = if copia { Some(cliente.crear_superficie_en(dibuja, ancho, alto, formato, true)?) } else { None };
        if quien_muestra.puede(puede::IMPORTA) && copia_en(quien_muestra) {
            // Si no admite esa forma o esa memoria, copia el procesador.
            if let Ok(vista) = cliente.importar(sistema.as_ref().unwrap_or(&origen).id(), muestra) {
                return Ok(Puente { origen, dibuja, muestra, paso: Paso::Pasa { sistema, vista, destino } });
            }
        }
        Ok(Puente { origen, dibuja, muestra, paso: Paso::Copia { sistema, destino } })
    }

    /// La superficie que se muestra en la otra gráfica.
    pub fn vista(&self) -> &Superficie {
        match &self.paso {
            Paso::Misma(s) => s,
            Paso::Pasa { destino, .. } | Paso::Copia { destino, .. } => destino,
        }
    }

    /// Si las dos gráficas usan la misma memoria.
    pub fn sin_copia(&self) -> bool {
        matches!(self.paso, Paso::Misma(_))
    }

    /// Copia la zona entre dos superficies de `grafica` con su motor, y espera.
    fn copiar_en(cliente: &Cliente, grafica: u32, de: &Superficie, a: &Superficie, zona: Rectangulo) -> Res<()> {
        let cuerpo =
            CuerpoCopia { origen: de.id(), destino: a.id(), rect_origen: zona, rect_destino: zona, ..CuerpoCopia::default() };
        let (motor, valla) = cliente.operar(operacion::COPIAR, &cuerpo)?;
        // La gráfica va en los 16 bits altos.
        cliente.esperar_valla(motor | (grafica.wrapping_add(1) << 16), valla, PLAZO_COPIA)
    }

    /// Pasa la zona dibujada. El dibujo ya tiene que haber terminado.
    pub fn pasar(&self, cliente: &Cliente, zona: Rectangulo) -> Res<()> {
        let sistema = match &self.paso {
            Paso::Misma(_) => return Ok(()),
            Paso::Pasa { sistema, .. } | Paso::Copia { sistema, .. } => sistema.as_ref(),
        };
        if let Some(s) = sistema {
            Self::copiar_en(cliente, self.dibuja, &self.origen, s, zona)?;
        }
        match &self.paso {
            Paso::Pasa { vista, destino, .. } => Self::copiar_en(cliente, self.muestra, vista, destino, zona)?,
            Paso::Copia { destino, .. } => sistema.unwrap_or(&self.origen).copiar_a(destino, zona),
            Paso::Misma(_) => {}
        }
        Ok(())
    }

    /// Destruye sus superficies; la vista ya no puede estar en pantalla.
    pub fn soltar(self, cliente: &Cliente) -> Res<()> {
        match self.paso {
            Paso::Misma(vista) => cliente.destruir(vista)?,
            Paso::Pasa { sistema, vista, destino } => {
                // La vista usa la memoria de la otra: va primero.
                for s in [Some(vista), Some(destino), sistema].into_iter().flatten() {
                    cliente.destruir(s)?;
                }
            }
            Paso::Copia { sistema, destino } => {
                cliente.destruir(destino)?;
                if let Some(s) = sistema {
                    cliente.destruir(s)?;
                }
            }
        }
        cliente.destruir(self.origen)
    }
}
