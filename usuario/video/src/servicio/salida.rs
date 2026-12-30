//! La pantalla: quién es su dueño, el modo, la superficie a la vista (y que el
//! núcleo sepa cuál es, para seguir viéndose si cae), planos, cursor, gama,
//! audio de la salida y conexión de monitores.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::{
    BuferCreado, CambioPantalla, CambioPlano, ClasePlano, Cuando, Donde, EnPantalla, Encendida, Encender, EstadoConector, EstadoPlano, Forma,
    FormaCursor, Formato, Gama, PedidoBufer, Senal, TipoConector, TipoSenal,
};
use nv::interfaz::InfoPantalla;
use nv::tiempo::Instante;
use nv::{Error, Memoria};

use super::Servicio;
use super::peticiones::Fallo;
use crate::edid::Edid;
use crate::interfaz::Modo;
use crate::protocolo::{
    ConectorRed, CuerpoModo, CuerpoPlano, CuerpoSuperficie, ENTRADAS_GAMA, EstadoRed, ModoRed, SuperficieRed, evento, formato,
    tipo_conector,
};
use crate::protocolo::varias::HEREDADA;

/// Lado máximo de una superficie.
const LADO_MAXIMO: u32 = 16384;

/// Una superficie o un búfer de una conexión.
pub struct Superficie {
    /// Clave de la conexión que la creó.
    pub duena: u64,
    pub datos: SuperficieRed,
    pub formato: Formato,
    /// La gráfica que la tiene y su número en el módulo.
    pub grafica: u32,
    pub bufer: u32,
    /// Otra manija de su memoria, para que la use otra gráfica (`IMPORTAR`).
    pub memoria: Option<Memoria>,
}

/// Lo fijado por una dueña.
#[derive(Clone)]
pub struct Fijado {
    modo: Modo,
    /// Cómo quedó la pantalla.
    salida: Encendida,
}

#[derive(Default)]
pub struct Salida {
    /// La conexión dueña y la manija de la pantalla del núcleo (mientras la
    /// tiene, la consola no dibuja).
    pub duena: Option<(u64, Memoria)>,
    fijado: Option<Fijado>,
    /// La superficie que muestra el plano principal.
    visible: Option<u32>,
    plano: Option<u32>,
    cursor: Option<u32>,
    apagada: bool,
    /// Conector con el audio encendido, lo que pasó (0 sin encender, 1
    /// encendido, 2 falló) y por qué.
    audio: Option<u32>,
    pub audio_estado: u32,
    audio_fallo: String,
    /// Los conectores y si tenían monitor la última vez.
    conectados: Vec<(u32, bool)>,
    /// El tamaño que prefería la última vez cada pantalla virtual.
    preferidos: Vec<(u32, u32, u32)>,
}

impl Salida {
    pub fn es_de(&self, clave: u64) -> bool {
        self.duena.as_ref().is_some_and(|d| d.0 == clave)
    }

    pub fn usa(&self, superficie: u32) -> bool {
        [self.visible, self.plano, self.cursor].contains(&Some(superficie))
    }

    /// Se perdió la gráfica: nadie es dueño de nada. Los conectores se quedan
    /// para poder decir cuáles se fueron.
    pub fn vaciar(&mut self) {
        *self = Salida {
            conectados: core::mem::take(&mut self.conectados),
            preferidos: core::mem::take(&mut self.preferidos),
            ..Salida::default()
        };
    }

    pub fn olvidar_conectores(&mut self) -> Vec<(u32, bool)> {
        core::mem::take(&mut self.conectados)
    }

    pub fn con_monitor(&self) -> Vec<u32> {
        self.conectados.iter().filter(|c| c.1).map(|c| c.0).collect()
    }
}

/// Cómo viaja un tipo de conector.
pub fn tipo_red(t: TipoConector) -> u32 {
    match t {
        TipoConector::Hdmi => tipo_conector::HDMI,
        TipoConector::DisplayPort | TipoConector::UsbC => tipo_conector::DISPLAYPORT,
        TipoConector::Dvi => tipo_conector::DVI,
        TipoConector::Edp | TipoConector::Lvds | TipoConector::Dsi => tipo_conector::PANEL,
        TipoConector::Vga => tipo_conector::VGA,
        TipoConector::Virtual | TipoConector::Otro => tipo_conector::OTRO,
    }
}

/// Cómo describe el núcleo una superficie que se ve con `modo`; `None` si no
/// sabe dibujar en ese formato.
fn info_nucleo(s: &Superficie, modo: &Modo) -> Option<InfoPantalla> {
    let (formato, mascaras) = match s.formato {
        // En memoria, azul primero.
        Formato::Xrgb8888 | Formato::Argb8888 => (1, [0; 4]),
        Formato::Xrgb2101010 | Formato::Argb2101010 => (2, [0x3ff0_0000, 0x000f_fc00, 0x0000_03ff, 0xc000_0000]),
        _ => return None,
    };
    Some(InfoPantalla {
        ancho: modo.ancho,
        alto: modo.alto,
        pixeles_por_linea: s.datos.paso / 4,
        formato,
        mascaras,
        tamano: u64::from(s.datos.paso) * u64::from(modo.alto),
    })
}

/// Dos modos que se programan igual.
pub fn mismo_modo(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.reloj_khz, a.h_total, a.v_total, a.entrelazado)
        == (b.ancho, b.alto, b.reloj_khz, b.h_total, b.v_total, b.entrelazado)
}

impl Servicio {
    // --- Superficies ---------------------------------------------------------------------

    /// `en`: en qué gráfica.
    pub fn crear_superficie(&mut self, clave: u64, en: u32, c: CuerpoSuperficie) -> Result<(u32, Memoria), Fallo> {
        let formato = formato::de(c.formato).ok_or_else(|| Fallo::argumento(format!("formato {} desconocido", c.formato)))?;
        if c.ancho == 0 || c.alto == 0 || c.ancho > LADO_MAXIMO || c.alto > LADO_MAXIMO {
            return Err(Fallo::argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", c.ancho, c.alto, LADO_MAXIMO)));
        }
        let forma = Forma { ancho: c.ancho, alto: c.alto, formato };
        self.reservar(clave, en, 0, c.sistema != 0, Some(forma))
    }

    /// Un búfer sin forma, para órdenes, sombreadores y datos.
    pub fn crear_bufer(&mut self, clave: u64, en: u32, bytes: u64, sistema: bool) -> Result<(u32, Memoria), Fallo> {
        if bytes == 0 || bytes > 1 << 30 {
            return Err(Fallo::argumento(format!("búfer de {} bytes: va de 1 byte a 1 GiB", bytes)));
        }
        self.reservar(clave, en, bytes, sistema, None)
    }

    /// Reserva en la gráfica; devuelve también la memoria para mandársela a su
    /// dueño.
    fn reservar(
        &mut self,
        clave: u64,
        en: u32,
        bytes: u64,
        sistema: bool,
        forma: Option<Forma>,
    ) -> Result<(u32, Memoria), Fallo> {
        let donde = if sistema { Donde::Sistema } else { Donde::Video };
        let creado = self.controlador_de(en)?.crear_bufer(&PedidoBufer { donde, forma, bytes })?;
        Ok(self.anotar_superficie(clave, en, bytes, sistema, forma, creado))
    }

    /// Le da número a un búfer que ya existe en el módulo de la gráfica `en`.
    pub fn anotar_superficie(
        &mut self,
        clave: u64,
        en: u32,
        bytes: u64,
        sistema: bool,
        forma: Option<Forma>,
        creado: BuferCreado,
    ) -> (u32, Memoria) {
        let formato = forma.map_or(Formato::Xrgb8888, |f| f.formato);
        let (ancho, alto, paso) = match forma {
            Some(f) => (f.ancho, f.alto, creado.paso),
            None => {
                let ancho = bytes.div_ceil(4) as u32;
                (ancho, 1, ancho * 4)
            }
        };
        let id = self.siguiente_superficie;
        self.siguiente_superficie += 1;
        let datos = SuperficieRed {
            id,
            ancho,
            alto,
            paso,
            formato: formato::numero(formato),
            sistema: u32::from(sistema),
            bytes: creado.bytes,
            desplazamiento: 0,
            direccion: creado.direccion,
        };
        // Sin la otra manija solo falta poder pasarla a otra gráfica.
        let memoria = creado.memoria.duplicar_igual().ok().map(Memoria::desde_manija);
        self.superficies.insert(id, Superficie { duena: clave, datos, formato, grafica: en, bufer: creado.id, memoria });
        (id, creado.memoria)
    }

    /// Suelta una superficie que ya nadie usa.
    pub fn quitar_superficie(&mut self, id: u32) -> Result<(), Fallo> {
        match self.superficies.remove(&id) {
            Some(s) => Ok(self.controlador_de(s.grafica)?.destruir_bufer(s.bufer)?),
            None => Ok(()),
        }
    }

    /// La superficie `id` de la conexión `clave`.
    pub fn superficie(&self, clave: u64, id: u32) -> Result<&Superficie, Fallo> {
        self.superficies
            .get(&id)
            .filter(|s| s.duena == clave)
            .ok_or_else(|| Fallo::argumento(format!("la conexión no tiene la superficie {}", id)))
    }

    pub fn destruir(&mut self, clave: u64, id: u32) -> Result<(), Fallo> {
        let grafica = self.superficie(clave, id)?.grafica;
        if self.salida.usa(id) || self.en_pantalla(id) {
            return Err(Fallo::nuevo(Error::Ocupado, format!("la superficie {} se está mostrando", id)));
        }
        // Lo mandado a la gráfica puede seguir usándola, y la pantalla puede
        // no haber pasado todavía a la siguiente.
        if self.es_principal(grafica) {
            self.terminar_aceleracion();
            self.terminar_cambio()?;
        }
        self.terminar_en(grafica)?;
        self.quitar_superficie(id)?;
        self.adoptar();
        Ok(())
    }

    /// Que la pantalla ya no lea ninguna superficie anterior.
    pub fn terminar_cambio(&mut self) -> Result<(), Fallo> {
        if self.salida.apagada {
            return Ok(());
        }
        let Some(salida) = self.salida_actual() else { return Ok(()) };
        match self.controlador() {
            Ok(c) => Ok(c.terminar_cambio(salida.conector)?),
            Err(_) => Ok(()),
        }
    }

    // --- Conectores y modos --------------------------------------------------------------

    fn conectores_actuales(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        Ok(self.controlador()?.conectores()?)
    }

    pub fn mirar_conectores(&mut self) {
        if let Ok(c) = self.conectores_actuales() {
            self.salida.conectados = c.iter().map(|c| (c.id, c.conectado)).collect();
        }
    }

    /// Avisa lo que se conectó o desconectó; si volvió el monitor del modo
    /// fijado, se le vuelve a programar.
    pub fn revisar_conectores(&mut self) {
        if !self.suscritos(evento::CONEXION | evento::PANTALLAS) && self.salida.duena.is_none() {
            return;
        }
        let Ok(c) = self.conectores_actuales() else { return };
        let ahora: Vec<(u32, bool)> = c.iter().map(|c| (c.id, c.conectado)).collect();
        let antes = core::mem::replace(&mut self.salida.conectados, ahora.clone());
        // Los de una rama de DisplayPort se van enteros.
        for (id, _) in antes.iter().filter(|(id, con)| *con && !ahora.iter().any(|a| a.0 == *id)) {
            self.avisar(evento::CONEXION, *id, 0);
            self.avisar_conexion(None, *id, false);
        }
        for &(id, conectado) in &ahora {
            if antes.contains(&(id, conectado)) {
                continue;
            }
            self.avisar(evento::CONEXION, id, u64::from(conectado));
            self.avisar_conexion(None, id, conectado);
            if conectado && self.salida.fijado.as_ref().is_some_and(|f| f.salida.conector == id) {
                self.reponer_pantalla();
            } else if conectado && let Some(principal) = self.id_principal() {
                self.reponer_puesta(principal, id);
            }
        }
        for k in c.iter().filter(|k| k.tipo == TipoConector::Virtual && k.conectado) {
            self.revisar_preferido(k.id);
        }
    }

    /// Una pantalla virtual dice con su modo preferido el tamaño de la ventana
    /// del anfitrión: si cambió, se avisa como un cambio de monitor para que
    /// quien tiene la pantalla vuelva a elegir su modo.
    fn revisar_preferido(&mut self, id: u32) {
        let Ok(controlador) = self.controlador() else { return };
        let Ok(Some(modos)) = controlador.modos(id) else { return };
        let Some(m) = modos.iter().find(|m| m.preferido) else { return };
        let ahora = (id, m.ancho, m.alto);
        match self.salida.preferidos.iter().position(|p| p.0 == id) {
            Some(i) if self.salida.preferidos[i] == ahora => return,
            Some(i) => self.salida.preferidos[i] = ahora,
            None => self.salida.preferidos.push(ahora),
        }
        self.avisar(evento::CONEXION, id, 1);
        self.avisar_conexion(None, id, true);
    }

    pub fn conectores(&mut self) -> Result<Vec<ConectorRed>, Fallo> {
        let activo = self.salida_actual().map(|s| s.conector);
        let apagada = self.salida.apagada;
        Ok(self
            .conectores_actuales()?
            .iter()
            .map(|c| {
                let tipo = tipo_red(c.tipo);
                let mut r = ConectorRed {
                    id: c.id,
                    tipo,
                    conectado: u32::from(c.conectado),
                    activo: u32::from(!apagada && activo == Some(c.id)),
                    ..ConectorRed::default()
                };
                let nombre = format!("{}-{}", tipo_conector::nombre(tipo), c.id.saturating_add(1));
                administrador::fijar_texto(&mut r.nombre, &nombre);
                r
            })
            .collect())
    }

    pub fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        match self.id_principal() {
            Some(principal) => self.edid_de(principal, conector),
            None => Ok(self.controlador()?.edid(conector)?),
        }
    }

    /// El monitor de un conector: sus bytes y lo que dicen.
    fn monitor(&mut self, conector: u32) -> Result<(Vec<u8>, Edid), Fallo> {
        let bytes = self.edid(conector)?;
        let edid = Edid::leer(&bytes)?;
        Ok((bytes, edid))
    }

    pub fn modos(&mut self, conector: u32) -> Result<Vec<ModoRed>, Fallo> {
        let modos = match self.controlador()?.modos(conector)? {
            Some(propios) => propios,
            None => self.monitor(conector)?.1.modos(),
        };
        Ok(modos.iter().map(ModoRed::from).collect())
    }

    pub fn estado(&mut self, clave: u64) -> Result<EstadoRed, Fallo> {
        let actual = self.salida_actual();
        self.controlador()?;
        let mut r = EstadoRed {
            duena: match &self.salida.duena {
                Some((d, _)) if *d == clave => 1,
                Some(_) => 2,
                None => 0,
            },
            ..EstadoRed::default()
        };
        if let Some(s) = &actual {
            r.conector = s.conector;
            r.hdmi = u32::from(s.senal == TipoSenal::Hdmi);
            r.encendida = u32::from(!self.salida.apagada);
        }
        if let Some(f) = &self.salida.fijado {
            r.modo = ModoRed::from(&f.modo);
            if let Some(s) = self.salida.visible.and_then(|id| self.superficies.get(&id)) {
                r.direccion = s.datos.direccion;
                if s.duena == clave {
                    r.superficie = s.datos.id;
                }
            }
        } else if let Some(s) = &actual {
            r.modo = ModoRed::from(&s.modo);
            // Se sabe el modo aunque no se sepa describir la imagen.
            r.direccion = s.superficie.map_or(0, |i| i.direccion);
        }
        Ok(r)
    }

    // --- Dueño de la pantalla ------------------------------------------------------------

    pub fn tomar(&mut self, clave: u64) -> Result<(), Fallo> {
        match &self.salida.duena {
            Some((d, _)) if *d == clave => return Ok(()),
            Some(_) => return Err(Fallo::nuevo(Error::Ocupado, String::from("la pantalla es de otra conexión"))),
            None => {}
        }
        // Sin la parte de pantalla en marcha no hay qué tomar.
        self.conectores_actuales()?;
        let recurso = self
            .recurso_pantalla
            .as_ref()
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, String::from("el proceso no recibió el recurso de pantalla")))?;
        // Desde aquí la consola del núcleo no dibuja.
        let (consola, info) = recurso.pantalla().map_err(|e| Fallo::nucleo("PantallaObtener", e))?;
        // Una gráfica que eligió la persona y no tiene la imagen del firmware no
        // tiene nada que tomar.
        let ajena = self.preferida.is_some() && self.controlador()?.encendidas().is_empty();
        if !ajena {
            self.controlador()?.tomar_pantalla(&consola, &info)?;
        }
        self.salida.duena = Some((clave, consola));
        Ok(())
    }

    pub fn exigir_duena(&self, clave: u64) -> Result<(), Fallo> {
        if self.salida.es_de(clave) {
            Ok(())
        } else {
            Err(Fallo::nuevo(Error::EstadoIncorrecto, String::from("la conexión no es la dueña de la pantalla (TOMAR)")))
        }
    }

    /// Restaura lo que dejó el firmware y devuelve la consola al núcleo.
    pub fn liberar_pantalla(&mut self) {
        if self.salida.duena.is_none() {
            return;
        }
        self.apagar_audio();
        self.rearmar_vsync();
        self.soltar_puestas();
        if let Ok(c) = self.controlador() {
            for f in c.restaurar() {
                self.anotar(format!("FALLO al {}", f));
            }
        }
        // Primero el núcleo vuelve a la imagen del firmware; al soltar la
        // manija la consola redibuja en ella.
        if let Some(r) = &self.recurso_pantalla {
            if let Err(e) = r.cambiar_pantalla(None) {
                self.anotar(format!("FALLO PantallaCambiar(0): {:?} ({})", e, e.nombre()));
            }
        }
        self.salida.duena = None;
        self.salida.fijado = None;
        self.salida.visible = None;
        self.salida.plano = None;
        self.salida.cursor = None;
        self.salida.apagada = false;
        self.asegurar_imagen();
        self.encender_audio();
        self.adoptar();
    }

    /// Con la consola del núcleo ya dibujada en la imagen del firmware: si la
    /// pantalla quedó en negro, la enciende de nuevo.
    fn asegurar_imagen(&mut self) {
        let Ok(c) = self.controlador() else { return };
        match c.asegurar_imagen() {
            Ok(None) => {}
            Ok(Some(que)) => self.anotar(format!("pantalla: {}", que)),
            Err(f) => self.anotar(format!("FALLO la pantalla no se ve: {}", f)),
        }
    }

    /// Tras fijar un modo: que lo que sale por el cable no sea todo negro si la
    /// superficie tiene algo (E-272).
    fn exigir_imagen(&mut self, conector: u32, bufer: u32) -> Result<(), Fallo> {
        match self.controlador()?.comprobar_imagen(conector, bufer) {
            Ok(None) => Ok(()),
            Ok(Some(que)) => {
                self.anotar(format!("pantalla: al fijar el modo, {}", que));
                Ok(())
            }
            Err(f) => {
                // El informe de la pantalla que trae va en la contestación.
                self.anotar(format!("FALLO la imagen fijada no se ve: {}", f.texto.lines().next().unwrap_or_default()));
                Err(f.into())
            }
        }
    }

    /// Le dice al núcleo cuál es la imagen a la vista, para que la consola y la
    /// pantalla de fallo salgan en ella.
    fn informar_nucleo(&mut self, id: u32, modo: &Modo) {
        let (Some(recurso), Some(s), Some(p)) = (&self.recurso_pantalla, self.superficies.get(&id), &self.principal) else {
            return;
        };
        let Some((memoria, desde)) = p.ver().imagen_nucleo(s.bufer) else { return };
        let Some(info) = info_nucleo(s, modo) else { return };
        if let Err(error) = recurso.cambiar_pantalla(Some((memoria, desde, &info))) {
            let texto = format!(
                "FALLO PantallaCambiar({}×{}, {:#x}): {:?} ({}); si el núcleo cae, no se verá",
                info.ancho,
                info.alto,
                desde,
                error,
                error.nombre()
            );
            self.anotar(texto);
        }
    }

    /// Comprueba que una superficie se puede mostrar con `modo`.
    fn para_mostrar(&mut self, clave: u64, id: u32, modo: &Modo) -> Result<u32, Fallo> {
        let s = self.superficie(clave, id)?;
        let (sistema, grafica) = (s.datos.sistema != 0, s.grafica);
        if !self.es_principal(grafica) {
            return Err(Fallo::argumento(format!("la superficie {} es de la gráfica {}: a la principal se pasa con IMPORTAR", id, grafica)));
        }
        if sistema && !self.controlador()?.capacidades().muestra_sistema {
            return Err(Fallo::argumento(format!("la superficie {} está en memoria del sistema: no se puede mostrar", id)));
        }
        let s = self.superficie(clave, id)?;
        if s.datos.ancho < modo.ancho || s.datos.alto < modo.alto {
            return Err(Fallo::argumento(format!(
                "la superficie {} mide {}×{} y el modo {}×{}",
                id, s.datos.ancho, s.datos.alto, modo.ancho, modo.alto
            )));
        }
        Ok(s.bufer)
    }

    /// Pone `modo` en un conector mostrando `bufer` y anota cómo quedó.
    fn encender(&mut self, conector: u32, modo: Modo, bufer: u32, monitor: Option<Vec<u8>>) -> Result<(), Fallo> {
        let cambio = CambioPantalla {
            senal: Some(Senal::Encender(Box::new(Encender { modo, monitor, ..self.senal_pedida(conector, &modo) }))),
            planos: alloc::vec![CambioPlano::imagen(bufer)],
            ..CambioPantalla::de(conector)
        };
        let c = self.controlador()?;
        c.aplicar(&[cambio], Cuando::Ahora)?;
        let salida = c.encendidas().into_iter().find(|e| e.conector == conector).unwrap_or(Encendida {
            conector,
            modo,
            senal: TipoSenal::Virtual,
            reloj_khz: modo.reloj_khz,
            superficie: None,
        });
        self.salida.fijado = Some(Fijado { modo, salida });
        Ok(())
    }

    pub fn fijar_modo(&mut self, clave: u64, conector: u32, c: CuerpoModo) -> Result<u32, Fallo> {
        self.exigir_duena(clave)?;
        let modo = Modo::from(&c.modo);
        let principal = self.id_principal().unwrap_or(HEREDADA);
        let monitor = self.monitor(conector);
        let controlador = self.controlador()?;
        let propios = controlador.modos(conector)?;
        let puesto = controlador.encendidas().first().map(|e| e.modo);
        let igual = |m: &Modo| mismo_modo(m, &modo);
        let declarado = match (&propios, &monitor) {
            (Some(lista), _) => lista.iter().any(igual),
            (None, Ok((_, m))) => m.modos().iter().any(igual),
            (None, Err(_)) => false,
        };
        // Una pantalla virtual toma cualquier medida que admita su controlador,
        // que la comprueba al encender: es la de la ventana del anfitrión.
        let libre = controlador.conectores()?.iter().any(|c| c.id == conector && c.tipo == TipoConector::Virtual);
        if !libre && !declarado && !puesto.as_ref().is_some_and(igual) {
            let motivo = match &monitor {
                Err(e) if propios.is_none() => format!("no se pudo leer el monitor: {}", e.texto),
                _ => String::from("el monitor no lo declara"),
            };
            return Err(Fallo::argumento(format!("modo {}×{} a {} kHz: {}", modo.ancho, modo.alto, modo.reloj_khz, motivo)));
        }
        let id = match c.superficie {
            0 => {
                let negra = CuerpoSuperficie { ancho: modo.ancho, alto: modo.alto, formato: formato::XRGB8888, sistema: 0 };
                self.crear_superficie(clave, principal, negra)?.0
            }
            id => id,
        };
        let bufer = self.para_mostrar(clave, id, &modo)?;
        self.apagar_audio();
        self.rearmar_vsync();
        let (bytes, edid) = match monitor {
            Ok((bytes, edid)) => (Some(bytes), Some(edid)),
            Err(_) => (None, None),
        };
        match self.encender(conector, modo, bufer, bytes) {
            Ok(()) => {
                self.salida.visible = Some(id);
                self.salida.apagada = false;
                self.anotar_imagen(principal, conector, bufer);
                self.informar_nucleo(id, &modo);
                let vista = self.exigir_imagen(conector, bufer);
                // El monitor ya se leyó: leerlo por I2C cuesta decenas de ms.
                self.encender_audio_con(edid);
                vista.map(|()| id)
            }
            Err(f) => {
                // La pantalla volvió sola a lo anterior: el audio también.
                self.encender_audio();
                Err(f)
            }
        }
    }

    /// El conector y el modo fijados.
    fn fijado(&self, clave: u64) -> Result<(u32, Modo), Fallo> {
        self.exigir_duena(clave)?;
        self.salida
            .fijado
            .as_ref()
            .map(|f| (f.salida.conector, f.modo))
            .ok_or_else(|| Fallo::nuevo(Error::EstadoIncorrecto, String::from("primero se fija un modo (FIJAR_MODO)")))
    }

    /// Un cambio que no toca la señal.
    fn cambiar(&mut self, cambio: CambioPantalla, cuando: Cuando) -> Result<(), Fallo> {
        Ok(self.controlador()?.aplicar(&[cambio], cuando)?)
    }

    pub fn mostrar(&mut self, clave: u64, id: u32, en_vsync: bool) -> Result<i64, Fallo> {
        let (conector, modo) = self.fijado(clave)?;
        let bufer = self.para_mostrar(clave, id, &modo)?;
        self.cambiar(CambioPantalla::mostrar(conector, bufer), if en_vsync { Cuando::EnVsync } else { Cuando::Ahora })?;
        self.salida.visible = Some(id);
        if let Some(principal) = self.id_principal() {
            self.anotar_imagen(principal, conector, bufer);
        }
        let instante = Instante::ahora().como_ns();
        self.informar_nucleo(id, &modo);
        Ok(instante)
    }

    /// El búfer de una superficie que va encima, de cualquier medida; 0 es
    /// ninguna.
    fn encima(&mut self, clave: u64, id: u32) -> Result<Option<u32>, Fallo> {
        match id {
            0 => Ok(None),
            id => self.para_mostrar(clave, id, &Modo::default()).map(Some),
        }
    }

    pub fn plano(&mut self, clave: u64, id: u32, c: CuerpoPlano) -> Result<(), Fallo> {
        let (conector, _) = self.fijado(clave)?;
        let estado = self.encima(clave, id)?.map(|bufer| EstadoPlano {
            destino: Some(EnPantalla { x: c.x, y: c.y, ancho: c.ancho, alto: c.alto }),
            alfa: c.alfa.min(255) as u8,
            ..EstadoPlano::entero(bufer)
        });
        let planos = alloc::vec![CambioPlano { plano: ClasePlano::Superpuesto(0), estado }];
        self.cambiar(CambioPantalla { planos, ..CambioPantalla::de(conector) }, Cuando::Ahora)?;
        self.salida.plano = (id != 0).then_some(id);
        Ok(())
    }

    pub fn cursor(&mut self, clave: u64, id: u32, punta: (u32, u32)) -> Result<(), Fallo> {
        let (conector, _) = self.fijado(clave)?;
        let forma = self.encima(clave, id)?.map(|bufer| FormaCursor { bufer, punta });
        self.cambiar(CambioPantalla { cursor: Some(forma), ..CambioPantalla::de(conector) }, Cuando::Ahora)?;
        self.salida.cursor = (id != 0).then_some(id);
        Ok(())
    }

    pub fn mover_cursor(&mut self, clave: u64, x: i32, y: i32) -> Result<(), Fallo> {
        let (conector, _) = self.fijado(clave)?;
        Ok(self.controlador()?.mover_cursor(conector, x, y)?)
    }

    pub fn gama(&mut self, clave: u64, bytes: &[u8]) -> Result<(), Fallo> {
        let (conector, _) = self.fijado(clave)?;
        let gama = match bytes.len() {
            0 => None,
            n if n == ENTRADAS_GAMA * 6 => {
                let color = |c: usize| -> Vec<u16> {
                    bytes.chunks_exact(6).map(|e| u16::from_le_bytes([e[c * 2], e[c * 2 + 1]])).collect()
                };
                Some(Gama { rojo: color(0), verde: color(1), azul: color(2) })
            }
            n => return Err(Fallo::argumento(format!("tabla de gama de {} bytes: son {} o ninguno", n, ENTRADAS_GAMA * 6))),
        };
        self.cambiar(CambioPantalla { gama: Some(gama), ..CambioPantalla::de(conector) }, Cuando::Ahora)
    }

    /// La salida encendida: la del modo fijado o la del firmware.
    pub fn salida_actual(&self) -> Option<Encendida> {
        match &self.salida.fijado {
            Some(f) => Some(f.salida.clone()),
            None => self.principal.as_ref().and_then(|p| p.ver().encendidas().into_iter().next()),
        }
    }

    pub fn esperar_vsync(&mut self) -> Result<i64, Fallo> {
        if self.salida.apagada {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, String::from("la salida está apagada")));
        }
        let salida = self.salida_actual().ok_or_else(|| Fallo::nuevo(Error::EstadoIncorrecto, String::from("no hay ninguna salida encendida")))?;
        Ok(self.controlador()?.esperar_vsync(salida.conector)?)
    }

    pub fn apagar(&mut self, clave: u64) -> Result<(), Fallo> {
        let (conector, _) = self.fijado(clave)?;
        self.apagar_audio();
        self.rearmar_vsync();
        self.cambiar(CambioPantalla { senal: Some(Senal::Apagar), ..CambioPantalla::de(conector) }, Cuando::Ahora)?;
        self.salida.apagada = true;
        Ok(())
    }

    /// Vuelve a programar lo que se veía (tras dormir o reconectar el
    /// monitor). Dice si pudo.
    pub fn reponer_pantalla(&mut self) -> bool {
        self.rearmar_vsync();
        self.apagar_audio();
        if self.principal.is_none() {
            return true;
        }
        let bufer = self.salida.visible.and_then(|id| self.superficies.get(&id)).map(|s| s.bufer);
        let puesto = self.salida.fijado.as_ref().map(|f| (f.salida.conector, f.modo));
        let fallos: Vec<String> = match (puesto, bufer) {
            (Some((conector, modo)), Some(bufer)) if !self.salida.apagada => {
                self.encender(conector, modo, bufer, None).err().map(|f| f.texto).into_iter().collect()
            }
            (Some(_), _) => Vec::new(),
            (None, _) => match self.controlador() {
                Ok(c) => c.restaurar().into_iter().map(|f| f.texto).collect(),
                Err(_) => Vec::new(),
            },
        };
        let bien = fallos.is_empty();
        for f in fallos {
            self.anotar(format!("FALLO al reponer la pantalla: {}", f));
        }
        if let (Some((conector, modo)), Some(id)) = (puesto, self.salida.visible) {
            self.informar_nucleo(id, &modo);
            self.reponer_extras(conector);
        }
        self.encender_audio();
        bien
    }

    // --- Lo que cambia por `CAMBIAR` (`varias`) ------------------------------------------

    /// La pantalla que sigue el núcleo: la primera que se encendió en la principal.
    pub fn sigue_el_nucleo(&self, grafica: u32, conector: u32) -> bool {
        self.es_principal(grafica) && self.salida.fijado.as_ref().is_some_and(|f| f.salida.conector == conector)
    }

    pub fn hay_fijado(&self) -> bool {
        self.salida.fijado.is_some()
    }

    /// Entró un cambio en la pantalla que sigue el núcleo, o la primera de la
    /// principal. `imagen` es la superficie que pasó a mostrar.
    pub fn tras_cambio(&mut self, conector: u32, cambio: &CambioPantalla, imagen: Option<u32>) {
        if imagen.is_some() {
            self.salida.visible = imagen;
        }
        match &cambio.senal {
            Some(Senal::Encender(e)) => {
                let modo = e.modo;
                let salida = self.principal.as_ref().and_then(|p| p.ver().encendidas().into_iter().find(|e| e.conector == conector));
                let salida = salida.unwrap_or(Encendida {
                    conector,
                    modo,
                    senal: TipoSenal::Virtual,
                    reloj_khz: modo.reloj_khz,
                    superficie: None,
                });
                self.salida.fijado = Some(Fijado { modo, salida });
                self.salida.apagada = false;
            }
            Some(Senal::Apagar) => self.salida.apagada = true,
            None => {}
        }
        let modo = self.salida.fijado.as_ref().map(|f| f.modo);
        if let (Some(modo), Some(id), false) = (modo, imagen, self.salida.apagada) {
            self.informar_nucleo(id, &modo);
        }
    }

    pub fn salida_apagada(&self) -> bool {
        self.salida.apagada
    }

    /// Las comprobaciones de la pantalla dejan lo del firmware: se vuelve a lo
    /// que la dueña había fijado (sin plano ni cursor, que quedaron quitados).
    pub fn tras_probar_pantalla(&mut self) {
        self.salida.plano = None;
        self.salida.cursor = None;
        self.reponer_pantalla();
        if let Some(principal) = self.id_principal() {
            self.reponer_puestas(principal);
        }
    }

    // --- Audio de la salida --------------------------------------------------------------

    pub fn apagar_audio(&mut self) {
        let Some(conector) = self.salida.audio.take() else { return };
        if let Ok(c) = self.controlador() {
            c.apagar_audio(conector);
        }
        self.salida.audio_estado = 0;
    }

    /// Prepara el audio de la salida encendida si su monitor lo declara.
    pub fn encender_audio(&mut self) {
        self.encender_audio_con(None);
    }

    /// Igual, con el monitor de esa salida si esta petición ya lo leyó.
    fn encender_audio_con(&mut self, leido: Option<Edid>) {
        self.apagar_audio();
        self.salida.audio_fallo.clear();
        let Some(salida) = self.salida_actual() else { return };
        let Some(monitor) = leido.or_else(|| self.monitor(salida.conector).ok().map(|m| m.1)) else { return };
        let Some(audio_monitor) = monitor.audio() else { return };
        if !salida.senal.lleva_sonido() {
            // No es un fallo: así enciende la salida el firmware.
            self.salida.audio_fallo = String::from("sin encender: la señal es DVI, que no lleva sonido; al fijar un modo sale como HDMI");
            return;
        }
        let Ok(c) = self.controlador() else { return };
        if !c.capacidades().sonido {
            self.salida.audio_fallo = String::from("sin encender: el módulo de esta gráfica no manda sonido por el cable");
            return;
        }
        match c.encender_audio(salida.conector, &audio_monitor) {
            Ok(()) => {
                self.salida.audio = Some(salida.conector);
                self.salida.audio_estado = 1;
            }
            Err(f) => {
                self.salida.audio_estado = 2;
                self.salida.audio_fallo = format!("{}", f);
                self.anotar(format!("FALLO audio de la salida: {}", f));
            }
        }
    }

    /// La salida que puede sonar y su monitor.
    pub fn salida_con_audio(&mut self) -> Option<(Encendida, Edid)> {
        let salida = self.salida_actual()?;
        let (_, monitor) = self.monitor(salida.conector).ok()?;
        monitor.audio().is_some().then_some((salida, monitor))
    }

    pub fn informe_salida(&self) -> String {
        let mut s = match (&self.salida.duena, &self.salida.fijado) {
            (None, _) => String::from("pantalla: sin dueña (lo que dejó el firmware)\n"),
            (Some((d, _)), None) => format!("pantalla: de la conexión {}, todavía sin modo\n", d),
            (Some((d, _)), Some(f)) => format!(
                "pantalla: de la conexión {}, {}×{} en el conector {}, superficie {:?}{}\n",
                d,
                f.modo.ancho,
                f.modo.alto,
                f.salida.conector,
                self.salida.visible,
                if self.salida.apagada { ", apagada" } else { "" }
            ),
        };
        s.push_str(&format!(
            "audio de la salida: {}\n",
            match self.salida.audio_estado {
                1 => "encendido",
                _ if !self.salida.audio_fallo.is_empty() => self.salida.audio_fallo.as_str(),
                _ => "sin encender (la salida no lo declara o no hay salida)",
            }
        ));
        s
    }
}
