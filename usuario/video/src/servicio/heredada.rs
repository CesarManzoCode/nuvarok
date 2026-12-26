//! La pantalla que dejó el firmware, como si fuera una gráfica: con ella hay
//! escritorio aunque ningún módulo sirva. No sabe cambiar de modo ni hablar con
//! el monitor; las superficies están en memoria del sistema y mostrar una es
//! copiarla. Escribir en la que está a la vista no se ve hasta mostrarla.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::Comun;
use controlador::familias::video::{
    BuferCreado, CambioPantalla, Capacidades, ClasePlano, ControladorVideo, Cuando, Encendida, EstadoConector, EstadoMemoria,
    EstadoPlano, Formato, Modo, PedidoBufer, Reanudacion, Senal, Suceso, TipoConector, TipoSenal,
};
use controlador::{Causa, Con, Fallo};
use nv::interfaz::{CLON_REBANADA, InfoPantalla, Paquete, mapeo};
use nv::tiempo::Instante;
use nv::{Memoria, Recurso};

use crate::tiempos;

/// El único conector.
const CONECTOR: u32 = 0;
const LADO_MAXIMO: u32 = 16384;
const PAGINA: u64 = 4096;
/// Nadie dice a cuántos cuadros sale: se cuenta como si fueran 60.
const MILIHERTZ: u32 = 60_000;

/// Memoria a la vista de este proceso; se quita al soltarla.
struct Mapeada {
    direccion: usize,
    largo: usize,
}

impl Mapeada {
    fn nueva(memoria: &Memoria, largo: usize) -> Result<Mapeada, Fallo> {
        let direccion = nv::memoria::mapear(memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR).con("EspacioMapear")?;
        Ok(Mapeada { direccion, largo })
    }
}

impl Drop for Mapeada {
    fn drop(&mut self) {
        // SEGURIDAD: el mapeo es de esta estructura y nadie guarda punteros a él.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.largo) };
    }
}

struct Reservado {
    mapa: Mapeada,
    /// Ancho, alto y paso, si es una imagen.
    forma: Option<(u32, u32, u32)>,
}

pub struct Heredada {
    info: InfoPantalla,
    modo: Modo,
    /// La pantalla, mientras el servicio la tiene tomada.
    pantalla: Option<Mapeada>,
    bufers: BTreeMap<u32, Reservado>,
    siguiente: u32,
    visible: Option<u32>,
    encendida: bool,
}

/// Lleva los 8 bits de un color al lugar que dice su máscara.
fn en_mascara(color: u32, mascara: u32) -> u32 {
    if mascara == 0 {
        return 0;
    }
    let desde = mascara.trailing_zeros();
    let tope = u64::from(mascara >> desde);
    ((u64::from(color) * tope / 255) as u32) << desde & mascara
}

/// Un punto XRGB8888 como lo espera la pantalla.
fn convertido(p: u32, info: &InfoPantalla) -> u32 {
    let (rojo, verde, azul) = (p >> 16 & 0xff, p >> 8 & 0xff, p & 0xff);
    match info.formato {
        0 => azul << 16 | verde << 8 | rojo,
        1 => p,
        _ => en_mascara(rojo, info.mascaras[0]) | en_mascara(verde, info.mascaras[1]) | en_mascara(azul, info.mascaras[2]),
    }
}

fn comprobar_info(info: &InfoPantalla) -> Result<(), Fallo> {
    let hacen_falta = u64::from(info.pixeles_por_linea) * 4 * u64::from(info.alto);
    if info.ancho == 0 || info.alto == 0 || info.pixeles_por_linea < info.ancho || info.formato > 2 || info.tamano < hacen_falta {
        return Err(Fallo::protocolo(format!("la pantalla del firmware no se sabe usar: {:?}", info)));
    }
    Ok(())
}

impl Heredada {
    pub fn nueva(recurso: &Recurso) -> Result<Heredada, Fallo> {
        // Solo para saber cómo es: al soltar la memoria la consola sigue.
        let (_, info) = recurso.pantalla().con("PantallaObtener")?;
        comprobar_info(&info)?;
        // Los tiempos son los de la fórmula CVT, salvo la medida, que puede no
        // ser múltiplo de 8.
        let modo = Modo { ancho: info.ancho, alto: info.alto, preferido: true, ..tiempos::cvt(info.ancho, info.alto, MILIHERTZ, false) };
        Ok(Heredada { info, modo, pantalla: None, bufers: BTreeMap::new(), siguiente: 1, visible: None, encendida: true })
    }

    fn exigir_conector(conector: u32) -> Result<(), Fallo> {
        if conector == CONECTOR {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector)))
        }
    }

    /// Qué búfer pide un cambio de plano, comprobado.
    fn revisar_plano(&self, estado: &EstadoPlano) -> Result<u32, Fallo> {
        if estado.origen.is_some() || estado.destino.is_some() || estado.alfa != 255 {
            return Err(Fallo::no_soportado("recortar, mover o transparentar la pantalla del firmware"));
        }
        match self.bufers.get(&estado.bufer).and_then(|b| b.forma) {
            Some((ancho, alto, _)) if ancho >= self.info.ancho && alto >= self.info.alto => Ok(estado.bufer),
            Some((ancho, alto, _)) => Err(Fallo::nuevo(
                Causa::Argumento,
                format!("la imagen mide {}×{} y la pantalla {}×{}", ancho, alto, self.info.ancho, self.info.alto),
            )),
            None => Err(Fallo::nuevo(Causa::Argumento, format!("el búfer {} no es una imagen", estado.bufer))),
        }
    }

    fn revisar(&self, c: &CambioPantalla) -> Result<Option<u32>, Fallo> {
        Heredada::exigir_conector(c.conector)?;
        if let Some(Senal::Encender(e)) = &c.senal {
            if (e.modo.ancho, e.modo.alto) != (self.info.ancho, self.info.alto) {
                return Err(Fallo::no_soportado("cambiar el modo que dejó el firmware"));
            }
        }
        if c.cursor.as_ref().is_some_and(Option::is_some)
            || c.gama.as_ref().is_some_and(Option::is_some)
            || c.matriz.as_ref().is_some_and(Option::is_some)
            || c.variable == Some(true)
        {
            return Err(Fallo::no_soportado("puntero, gama, matriz o frecuencia variable en la pantalla del firmware"));
        }
        let mut imagen = None;
        for p in &c.planos {
            match (p.plano, &p.estado) {
                (ClasePlano::Primario, Some(e)) => imagen = Some(self.revisar_plano(e)?),
                (ClasePlano::Primario, None) => return Err(Fallo::no_soportado("quitar el plano principal")),
                (ClasePlano::Superpuesto(_), Some(_)) => return Err(Fallo::no_soportado("un plano superpuesto")),
                (ClasePlano::Superpuesto(_), None) => {}
            }
        }
        if self.pantalla.is_none() {
            return Err(Fallo::nuevo(Causa::Suspendido, "la pantalla del firmware la tiene la consola del núcleo"));
        }
        Ok(imagen)
    }

    /// Copia una imagen a la pantalla; sin ella, la deja en negro.
    fn pintar(&self, imagen: Option<u32>) {
        let Some(pantalla) = &self.pantalla else { return };
        let origen = imagen.and_then(|id| self.bufers.get(&id)).and_then(|b| b.forma.map(|(_, _, paso)| (b.mapa.direccion, paso as usize)));
        let (ancho, paso) = (self.info.ancho as usize, self.info.pixeles_por_linea as usize * 4);
        for y in 0..self.info.alto as usize {
            let destino = (pantalla.direccion + y * paso) as *mut u32;
            match origen {
                // SEGURIDAD: `comprobar_info` y `revisar_plano` dicen que las dos
                // memorias tienen `alto` líneas de al menos `ancho` puntos.
                Some((base, suyo)) if self.info.formato == 1 => unsafe {
                    core::ptr::copy_nonoverlapping((base + y * suyo) as *const u32, destino, ancho);
                },
                Some((base, suyo)) => {
                    let linea = (base + y * suyo) as *const u32;
                    for x in 0..ancho {
                        // SEGURIDAD: igual que arriba. El cliente puede estar
                        // escribiendo: se lee una sola vez cada punto.
                        unsafe { destino.add(x).write_volatile(convertido(linea.add(x).read_volatile(), &self.info)) };
                    }
                }
                // SEGURIDAD: igual que arriba.
                None => unsafe { core::ptr::write_bytes(destino, 0, ancho) },
            }
        }
    }

    /// Duerme hasta el cuadro que sigue.
    fn esperar_cuadro(&self) -> i64 {
        let periodo = 1_000_000_000_000 / i64::from(MILIHERTZ);
        let ahora = Instante::ahora().como_ns();
        let sigue = (ahora / periodo).saturating_add(1).saturating_mul(periodo);
        nv::hilo::dormir_hasta(Instante::desde_ns(sigue));
        sigue
    }
}

impl Comun for Heredada {
    fn describir(&self) -> String {
        format!(
            "sin gráfica propia: {}×{} del firmware, {} puntos por línea, formato {}, {} búferes\n",
            self.info.ancho,
            self.info.alto,
            self.info.pixeles_por_linea,
            self.info.formato,
            self.bufers.len()
        )
    }

    fn diario(&self) -> Vec<String> {
        Vec::new()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion::default())
    }
}

impl ControladorVideo for Heredada {
    fn grafica(&self) -> String {
        String::from("pantalla del firmware")
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            pantallas: 1,
            lado_maximo: LADO_MAXIMO,
            formatos: alloc::vec![Formato::Xrgb8888, Formato::Argb8888],
            bits: 8,
            muestra_sistema: true,
            ..Capacidades::default()
        }
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(alloc::vec![EstadoConector { id: CONECTOR, tipo: TipoConector::Virtual, conectado: true, rama: None, brillo: false }])
    }

    fn edid(&mut self, _conector: u32) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("leer el monitor por la pantalla del firmware"))
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Heredada::exigir_conector(conector)?;
        Ok(Some(alloc::vec![self.modo]))
    }

    fn encendidas(&self) -> Vec<Encendida> {
        if !self.encendida {
            return Vec::new();
        }
        alloc::vec![Encendida {
            conector: CONECTOR,
            modo: self.modo,
            senal: TipoSenal::Virtual,
            reloj_khz: self.modo.reloj_khz,
            superficie: None,
        }]
    }

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (forma, bytes) = match &pedido.forma {
            Some(f) => {
                if !matches!(f.formato, Formato::Xrgb8888 | Formato::Argb8888) {
                    return Err(Fallo::no_soportado(&format!("una superficie {:?} en la pantalla del firmware", f.formato)));
                }
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("superficie de {}×{}", f.ancho, f.alto)));
                }
                let paso = (f.ancho * 4).next_multiple_of(256);
                (Some((f.ancho, f.alto, paso)), u64::from(paso) * u64::from(f.alto))
            }
            None => (None, pedido.bytes),
        };
        if bytes == 0 || bytes > 1 << 32 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("búfer de {} bytes", bytes)));
        }
        let bytes = bytes.next_multiple_of(PAGINA);
        let memoria = Memoria::crear(bytes).con("MemoriaCrear")?;
        let mapa = Mapeada::nueva(&memoria, bytes as usize)?;
        let suya = memoria.clonar(CLON_REBANADA, 0, bytes).con("MemoriaClonar")?;
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        self.bufers.insert(id, Reservado { mapa, forma });
        Ok(BuferCreado { id, paso: forma.map_or(0, |f| f.2), bytes, direccion: 0, memoria: suya })
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        if self.bufers.remove(&bufer).is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no existe el búfer {}", bufer)));
        }
        self.visible = self.visible.filter(|v| *v != bufer);
        Ok(())
    }

    fn memoria(&self) -> EstadoMemoria {
        EstadoMemoria { sistema: self.bufers.values().map(|b| b.mapa.largo as u64).sum(), ..EstadoMemoria::default() }
    }

    fn tomar_pantalla(&mut self, firmware: &Memoria, info: &InfoPantalla) -> Result<(), Fallo> {
        comprobar_info(info)?;
        if (info.ancho, info.alto) != (self.info.ancho, self.info.alto) {
            return Err(Fallo::protocolo(format!("la pantalla del firmware cambió de medida: {:?}", info)));
        }
        let largo = usize::try_from(info.tamano.next_multiple_of(PAGINA)).map_err(|_| Fallo::protocolo("pantalla demasiado grande"))?;
        self.pantalla = Some(Mapeada::nueva(firmware, largo)?);
        self.info = *info;
        Ok(())
    }

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        cambios.iter().try_for_each(|c| self.revisar(c).map(drop))
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if matches!(cuando, Cuando::ConAviso(_) | Cuando::Inmediato) {
            return Err(Fallo::no_soportado("elegir cuándo entra un cambio en la pantalla del firmware"));
        }
        self.comprobar(cambios)?;
        for c in cambios {
            let imagen = self.revisar(c)?;
            match &c.senal {
                Some(Senal::Encender(_)) => self.encendida = true,
                Some(Senal::Apagar) => self.encendida = false,
                None => {}
            }
            self.visible = imagen.or(self.visible);
            if cuando == Cuando::EnVsync {
                self.esperar_cuadro();
            }
            self.pintar(self.visible.filter(|_| self.encendida));
        }
        Ok(())
    }

    /// Al mostrar se copia: no queda nada a medias.
    fn terminar_cambio(&mut self, _conector: u32) -> Result<(), Fallo> {
        Ok(())
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        Heredada::exigir_conector(conector)?;
        Ok(self.esperar_cuadro())
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        self.visible = None;
        self.encendida = true;
        // La consola del núcleo la vuelve a dibujar.
        self.pantalla = None;
        Vec::new()
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }
}
