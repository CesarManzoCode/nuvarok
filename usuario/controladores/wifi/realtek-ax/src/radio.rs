//! La interfaz de red: encender y apagar, cambiar de canal, enviar y recibir,
//! y ser estación o punto de acceso. El encendido y la sintonía son distintos
//! en los 802.11ax y en los 802.11be.
//!
//! Con dos enlaces (8922A) el contexto de canal 1 es el de la segunda banda
//! base: se guarda hasta que el servicio activa los enlaces y entonces la radio
//! se reparte, una cadena para cada uno.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{
    AccionBa, Acceso, Ahorro, Ancho, Baliza, Banda, Canal, CanalPermitido, Capacidades, Clave, Contadores, ControladorWifi,
    Despertar, Enlace, Envio, Enviada, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Formato, Interfaz, Mac, Modo, Novedades,
    Region, Trama, UsoClave, recibida, descarga as descarga_wifi, sabe,
};
use controlador::familias::{Comun, Reanudacion};
use realtek_wifi::{Regs, Via};

use crate::anillos::{Entrega, Marca};
use crate::be::rfk::{self, Apartados, Calibrador, Lazo};
use crate::be::{self, phy};
use crate::archivo::{Archivo, Imagen};
use crate::averias::{self, Nivel};
use crate::capacidades::{self, Alcance, Cadenas};
use crate::chip::{Chip, Parametros};
use crate::conexion::{Conexion, Medio};
use crate::potencia::{self, Pedido, Tablas};
use crate::tssi;
use crate::efuse::Fabrica;
use crate::envio;
use crate::mac::FILTRO_RECEPCION;
use crate::ordenes::{Ordenes, confirma_ahorro};
use crate::recepcion::{C2H, INFORME, Paquetes, TRAMA, informe_de_entrega, informe_de_entrega_be, paquetes_be};
use crate::red::Firmware;
use crate::reparto::{Actividad, Bluetooth, Red};
use crate::sintonia::{Ajuste, Sintonia, Sintonizador};
use crate::transporte::Bus;
use crate::{banda_base, calibracion, coexistencia, descarga, dpd, encendido, mac, puerto, vela};

/// 0: 2,4 GHz, 1: 5 y 2: 6.
fn banda_de(s: &Sintonia) -> u8 {
    if s.seis { 2 } else { u8::from(s.cinco) }
}

fn ancho_de(ancho: Ancho) -> u8 {
    match ancho {
        Ancho::M40 => 1,
        Ancho::M80 => 2,
        Ancho::M160 => 3,
        _ => 0,
    }
}

/// El contexto de canal del segundo enlace y cuánto más allá están los
/// registros de su MAC.
const CONTEXTO_SEGUNDO: u8 = 1;
const SEGUNDO_MAC: u32 = 0x4000;

/// Sin una baliza en este tiempo, el segundo enlace se da por perdido (unas
/// treinta balizas de las corrientes).
const SILENCIO_DE_UN_ENLACE: i64 = 3_000_000_000;

/// El canal en que se queda la radio mientras no se pida otro.
const PRIMERO: Canal =
    Canal { banda: Banda::G2, primario: 2412, ancho: Ancho::M20, centro: 2412, centro2: 0, perforado: 0 };

struct Encendido {
    ordenes: Ordenes,
    canalizador: Canalizador,
}

/// Lo que pone el canal, según la generación.
enum Canalizador {
    Ax(Sintonizador),
    Be {
        base: BandaBase,
        lazo: Box<Lazo>,
        /// La banda en que quedó ajustado el lazo de potencia.
        banda: u8,
    },
}

/// Lo que la sintonía de los 802.11be toma de las tablas al encender.
enum BandaBase {
    R8922a(Box<phy::Ganancias>),
    R8922d(Box<be::d::phy::Banda>),
}

pub struct Radio {
    regs: Regs<Bus>,
    par: &'static Parametros,
    archivo: Archivo,
    imagen: Imagen,
    fabrica: Fabrica,
    corte: u8,
    encendido: Option<Encendido>,
    /// Lo que se vuelve a encender al reanudar.
    estaba_encendida: bool,
    suspendida: bool,
    ausente: bool,
    conexion: Conexion,
    /// Las que tiene este ejemplar; dos mientras no se le haya preguntado.
    cadenas: Cadenas,
    /// Si el firmware dijo que este ejemplar llega a 4096-QAM.
    qam_4096: bool,
    recorriendo: bool,
    sin_calibrar: bool,
    tablas: Tablas,
    /// Lo del lazo de potencia, en los chips que lo tienen escrito.
    lazo: Option<tssi::Datos>,
    /// La predistorsión del canal puesto, para seguirla con la temperatura.
    predistorsion: Option<dpd::Seguimiento>,
    /// El país y sus canales como los dio el servicio.
    pais: [u8; 2],
    permitidos: Vec<CanalPermitido>,
    potencia_del_usuario: Option<i8>,
    contextos: Vec<(u8, Canal)>,
    canal: Canal,
    /// El de la segunda banda base, mientras está en uso.
    partido: Option<Canal>,
    filtro: Filtro,
    cuentas: Contadores,
    diario: Vec<String>,
    /// Avisos de entrega por contar en la siguiente vuelta.
    por_contar: Vec<Entrega>,
    /// Categorías que se quedaron sin lugar, un bit por cada una.
    sin_lugar: u8,
    /// Lo que llegó mientras se esperaba una calibración (802.11be).
    apartados: Apartados,
    bluetooth: Bluetooth,
    /// Bytes recibidos y enviados en la revisión anterior.
    trafico: (u64, u64),
    /// Con qué despertar la próxima vez que se duerma.
    despertar: Option<Despertar>,
    /// Quedó velando y falta saber por qué se volvió.
    en_vela: bool,
    /// El chip, su bus y su firmware permiten quedar velando.
    sabe_velar: bool,
    /// Cuándo se oyó la última baliza del segundo enlace y con qué señal (dBm
    /// suavizados, en octavos).
    segundo_oido: Option<(i64, i16)>,
    /// Qué silicio es un 8922D; los demás no lo necesitan.
    pub silicio: Option<be::d::Silicio>,
}

impl Radio {
    /// `diario` trae lo que ya se hizo al tomar el aparato.
    pub fn nueva(
        regs: Regs<Bus>,
        par: &'static Parametros,
        archivo: Archivo,
        imagen: Imagen,
        fabrica: Fabrica,
        corte: u8,
        diario: Vec<String>,
    ) -> Radio {
        let tablas = Tablas::nuevas(&archivo, fabrica.rfe);
        let lazo = tssi::Datos::nuevos(par.chip, &archivo, &fabrica, par.phycap_dir);
        let bluetooth = Bluetooth::nuevo(par.chip, imagen.numero, fabrica.rfe, corte, fabrica.bt);
        let mut diario = diario;
        diario.extend(bluetooth.aviso(&imagen.version));
        let sabe_velar =
            par.chip != Chip::R8922d && regs.bus.puede_despertar() && archivo.elegir_clases(corte, &vela::CLASES).is_ok();
        Radio {
            despertar: None,
            en_vela: false,
            sabe_velar,
            bluetooth,
            trafico: (0, 0),
            lazo,
            predistorsion: None,
            tablas,
            pais: *b"00",
            permitidos: Vec::new(),
            potencia_del_usuario: None,
            regs,
            par,
            archivo,
            imagen,
            fabrica,
            corte,
            encendido: None,
            estaba_encendida: false,
            suspendida: false,
            ausente: false,
            conexion: Conexion::default(),
            cadenas: Cadenas { tx: banda_base::cadenas(par.chip), rx: banda_base::cadenas(par.chip) },
            qam_4096: false,
            recorriendo: false,
            sin_calibrar: false,
            contextos: Vec::new(),
            canal: PRIMERO,
            partido: None,
            filtro: Filtro::default(),
            cuentas: Contadores::default(),
            diario,
            por_contar: Vec::new(),
            sin_lugar: 0,
            apartados: Apartados::default(),
            segundo_oido: None,
            silicio: None,
        }
    }

    /// La variante que no llega a 4096-QAM, diga lo que diga el firmware.
    pub fn sin_4096(&mut self) {
        self.qam_4096 = false;
    }

    pub fn anotar(&mut self, texto: String) {
        if self.diario.len() >= 64 {
            self.diario.remove(0);
        }
        self.diario.push(texto);
    }

    /// Lo que solo dice el firmware y hay que saber antes de anunciarse: en el
    /// 8922A, si llega a 4096-QAM. Carga el firmware, pregunta y apaga; si no
    /// sale, queda dicho y no se anuncia.
    pub fn preguntar_alcance(&mut self) {
        if self.par.chip != Chip::R8922a {
            return;
        }
        match self.preguntar_modulacion() {
            Ok(v) => self.qam_4096 = v,
            Err(f) => self.anotar(format!("no se anuncia 4096-QAM: {}", f.texto)),
        }
    }

    fn preguntar_modulacion(&mut self) -> Result<bool, Fallo> {
        let (chip, corte, par) = (self.par.chip, self.corte, self.par);
        let banda_base = self.archivo.banda_base_mcu(corte)?;
        let r = &mut self.regs;
        encendido::encender(r, chip, corte, None).con("encender el MAC")?;
        let respuesta = be::descarga::cargar(r, par, corte, &self.imagen, &banda_base)
            .con("cargar el firmware")
            .and_then(|()| {
                be::efuse::activar(r, true);
                let v = Ordenes::default().llega_a_4096(r, chip);
                be::efuse::activar(r, false);
                v
            });
        Bus::parar(r, chip);
        let apagado = encendido::apagar(r, chip, corte);
        let _ = self.regs.comprobar("apagar tras preguntar");
        apagado.and(respuesta)
    }

    fn levantar(&mut self) -> Result<Encendido, Fallo> {
        let (chip, corte) = (self.par.chip, self.corte);
        if !self.tablas.completas() {
            return Err(Fallo::nuevo(Causa::FaltaFirmware, "el archivo de firmware no trae las tablas de potencia"));
        }
        if chip.es_be() {
            return self.levantar_be();
        }
        let r = &mut self.regs;
        encendido::encender(r, chip, corte, None).con("encender el MAC")?;
        r.bus.energia(true);
        // El ajuste del cristal de fábrica.
        let cristal = self.fabrica.cristal;
        if cristal != 0xff {
            for numero in [0x05, 0x04] {
                encendido::xtal(r, numero, cristal & 0x7f, 0xff)?;
            }
        }
        descarga::cargar(r, self.par, corte, &self.imagen).con("cargar el firmware")?;
        mac::iniciar(r, chip, corte).con("preparar el MAC")?;
        let mut ordenes = Ordenes::default();
        ordenes.confirma_ahorro = confirma_ahorro(chip, self.imagen.numero);
        ordenes.ajustar_descarga(r, self.par)?;
        let (tx, rx) = ordenes.cadenas(r, chip).con("preguntar las cadenas de radio")?;
        let hay = banda_base::cadenas(chip);
        let de = |n: u8| if n == 0 { hay } else { n.min(hay) };
        self.cadenas = Cadenas { tx: de(tx), rx: de(rx) };
        banda_base::encender(r, self.par, &self.archivo, &mut ordenes, self.fabrica.rfe, corte).con("encender la radio")?;
        calibracion::al_encender(r, chip, self.fabrica.rfe).con("calibrar la radio")?;
        coexistencia::iniciar(r, chip, self.fabrica.rfe)?;
        self.bluetooth.encender(r, &mut ordenes, self.par).con("preparar el reparto con el Bluetooth")?;
        potencia::iniciar(r, chip)?;
        if chip != Chip::R8852a {
            banda_base::camino_de_recepcion(r, chip)?;
        }
        let base = self.par.phycap_dir;
        let capacidades = |d: u32| {
            let i = (d as usize).checked_sub(base);
            i.and_then(|i| self.fabrica.capacidades.get(i)).copied().unwrap_or(0xff)
        };
        // La memoria de fábrica del 8852A no trae esos ajustes.
        let ajuste = if chip == Chip::R8852a {
            Ajuste::default()
        } else {
            Ajuste::nuevo(self.fabrica.ganancia_rx, capacidades)
        };
        let sintonizador = Sintonizador::nuevo(r, chip, &self.archivo, ajuste, self.fabrica.rfe, corte)?;
        let s = Sintonia::de(&self.canal)?;
        sintonizador.sintonizar(r, chip, &s, &mut ordenes, true).con("sintonizar el canal")?;
        let pedido = Pedido {
            pais: self.pais,
            primario_mhz: self.canal.primario,
            permitidos: &self.permitidos,
            del_usuario: self.potencia_del_usuario,
            chip,
            corte: self.corte,
        };
        potencia::poner(r, &self.tablas, &s, &pedido)?;
        self.predistorsion = calibracion::en_el_canal(r, chip, &mut ordenes, &s, self.fabrica.rfe, self.lazo.as_mut(), self.corte, true)
            .con("calibrar el canal")?;
        aplicar_filtro(r, false, &self.filtro, None, false, 0)?;
        r.bus.escuchar().con("empezar a recibir")?;
        Ok(Encendido { ordenes, canalizador: Canalizador::Ax(sintonizador) })
    }

    /// El encendido de los 802.11be: dos imágenes de firmware (la del MAC y la
    /// de la banda base) y las calibraciones a cargo de la primera.
    fn levantar_be(&mut self) -> Result<Encendido, Fallo> {
        let (chip, corte, par) = (self.par.chip, self.corte, self.par);
        let mut lazo = Lazo::nuevo(&self.archivo, &self.fabrica).ok_or_else(|| {
            Fallo::nuevo(Causa::FaltaFirmware, "el archivo de firmware no trae la deriva térmica de las dos cadenas")
        })?;
        let r = &mut self.regs;
        let mut ordenes = Ordenes::default();
        self.cadenas = Cadenas { tx: banda_base::cadenas(chip), rx: banda_base::cadenas(chip) };
        let s = Sintonia::de(&self.canal)?;
        let base = if let Some(silicio) = self.silicio {
            let banda =
                be::d::arrancar(r, par, &self.archivo, &self.imagen, &mut ordenes, &self.fabrica, corte, silicio)?;
            be::d::phy::sintonizar(r, &banda, &self.fabrica, &s, self.tablas.es_fcc(self.pais))
                .con("sintonizar el canal")?;
            BandaBase::R8922d(Box::new(banda))
        } else {
            let banda_base = self.archivo.banda_base_mcu(corte)?;
            encendido::encender(r, chip, corte, None).con("encender el MAC")?;
            be::descarga::cargar(r, par, corte, &self.imagen, &banda_base).con("cargar el firmware")?;
            be::mac::preparar(r, corte).con("preparar el MAC")?;
            Firmware { r: &mut *r, par, ordenes: &mut ordenes }.preparar_acuses()?;
            if r.via() == Via::Usb {
                be::enlace::usb_despues(r)?;
            } else {
                be::enlace::abrir(r)?;
            }
            ordenes.ajustar_descarga(r, par)?;
            ordenes.confirma_ahorro = confirma_ahorro(chip, self.imagen.numero);
            let ganancias = phy::encender(r, par, &self.archivo, &mut ordenes, &self.fabrica, corte)
                .con("encender la radio")?;
            coexistencia::iniciar_be(r, self.fabrica.rfe, corte)?;
            self.bluetooth.encender(r, &mut ordenes, par).con("preparar el reparto con el Bluetooth")?;
            phy::sintonizar(r, &ganancias, &self.fabrica, &s, corte, None).con("sintonizar el canal")?;
            BandaBase::R8922a(Box::new(ganancias))
        };
        r.bus.escuchar().con("empezar a recibir")?;
        let pedido = Pedido {
            pais: self.pais,
            primario_mhz: self.canal.primario,
            permitidos: &self.permitidos,
            del_usuario: self.potencia_del_usuario,
            chip,
            corte,
        };
        potencia::poner_be(r, &self.tablas, &s, &pedido, 0)?;
        aplicar_filtro(r, true, &self.filtro, None, false, 0)?;
        let mut calibrador = Calibrador {
            par,
            ordenes: &mut ordenes,
            apartados: &mut self.apartados,
            version: self.imagen.numero,
            corte,
            enlaces: None,
            silicio: self.silicio.map(|s| (s.aid, s.acv)),
        };
        // Una calibración que no acaba no impide usar la radio: queda dicho.
        let fallos = [calibrador.al_encender(r, &s), calibrador.en_el_canal(r, &s, &mut lazo)];
        for f in fallos.into_iter().filter_map(Result::err) {
            self.anotar(f.texto);
        }
        Ok(Encendido {
            ordenes,
            canalizador: Canalizador::Be { base, lazo: Box::new(lazo), banda: banda_de(&s) },
        })
    }

    /// Las calibraciones del canal puesto en los 802.11be. Al recorrer canales
    /// solo se ajusta el lazo de potencia cuando cambia la banda.
    fn calibrar_be(&mut self, s: &Sintonia, base: u8) {
        let enlaces = self
            .partido
            .and_then(|c| Some((base, [Sintonia::de(&self.canal).ok()?, Sintonia::de(&c).ok()?])));
        let Some(Encendido { ordenes, canalizador: Canalizador::Be { lazo, banda, .. } }) = &mut self.encendido else {
            return;
        };
        let mut calibrador = Calibrador {
            par: self.par,
            ordenes,
            apartados: &mut self.apartados,
            version: self.imagen.numero,
            corte: self.corte,
            enlaces,
            silicio: self.silicio.map(|s| (s.aid, s.acv)),
        };
        // El 8922D quita sus correcciones en cualquier canal que recorra.
        let cambia = base == 0 && core::mem::replace(banda, banda_de(s)) != banda_de(s);
        let otra = cambia || self.par.chip == Chip::R8922d;
        // El segundo enlace no recorre canales.
        let hecho = if !self.recorriendo || base == 1 {
            calibrador.en_el_canal(&mut self.regs, s, lazo)
        } else if otra {
            calibrador.al_recorrer(&mut self.regs, s, lazo)
        } else {
            Ok(())
        };
        if let Err(f) = hecho {
            self.anotar(f.texto);
        }
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        match self.levantar() {
            Ok(e) => {
                self.encendido = Some(e);
                Ok(())
            }
            Err(f) => {
                if let Err(otro) = self.detener() {
                    self.anotar(format!("apagar tras el fallo: {}", otro.texto));
                }
                Err(f)
            }
        }
    }

    fn detener(&mut self) -> Result<(), Fallo> {
        self.encendido = None;
        self.predistorsion = None;
        self.sin_lugar = 0;
        self.apartados = Apartados::default();
        self.recorriendo = false;
        self.partido = None;
        self.segundo_oido = None;
        self.conexion.olvidar();
        self.regs.bus.abandonar(&mut self.por_contar);
        self.regs.bus.callar();
        self.bluetooth.apagar(&mut self.regs);
        Bus::parar(&mut self.regs, self.par.chip);
        self.regs.bus.energia(false);
        let apagado = encendido::apagar(&mut self.regs, self.par.chip, self.corte);
        // Los fallos de registro que quedaran son de antes de apagar.
        let _ = self.regs.comprobar("apagar la radio");
        apagado
    }

    /// Cambia al firmware de vela, le repite la conexión y deja el chip dormido
    /// con la PME armada.
    fn velar(&mut self, que: &Despertar) -> Result<(), Fallo> {
        if self.partido.is_some() || self.recorriendo {
            return Err(Fallo::no_soportado("despertar al equipo a mitad de un recorrido o con dos enlaces"));
        }
        let (propia, punto) = self.conexion.velable()?;
        vela::validar(que, propia)?;
        let (chip, corte, rfe) = (self.par.chip, self.corte, self.fabrica.rfe);
        let imagen = self.archivo.elegir_clases(corte, &vela::CLASES)?;
        self.en_red(|c, fw, _| c.despertar(fw))?;
        self.regs.bus.vaciar(&mut self.por_contar).con("vaciar las colas antes de dormir")?;
        vela::cerrar_recepcion(&mut self.regs, chip)?;
        self.regs.bus.callar();
        let cargado = if chip.es_be() {
            let banda_base = self.archivo.banda_base_mcu(corte)?;
            be::descarga::cambiar(&mut self.regs, self.par, corte, &imagen, &banda_base)
        } else {
            descarga::cambiar(&mut self.regs, self.par, &imagen)
        };
        cargado.con("cargar el firmware de vela")?;
        let medio = self.medio();
        let Some(e) = &mut self.encendido else {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        };
        e.ordenes = Ordenes::default();
        if !chip.es_be() {
            banda_base::reavisar_radio(&mut self.regs, self.par, &self.archivo, &mut e.ordenes, rfe, corte)?;
        }
        let mut fw = Firmware { r: &mut self.regs, par: self.par, ordenes: &mut e.ordenes };
        self.conexion.restaurar(&mut fw, &medio).con("repetirle la conexión al firmware de vela")?;
        if chip.es_be() {
            let s = Sintonia::de(&self.canal)?;
            let mut calibrador = Calibrador {
                par: self.par,
                ordenes: &mut *fw.ordenes,
                apartados: &mut self.apartados,
                version: imagen.numero,
                corte,
                enlaces: None,
                silicio: None,
            };
            calibrador.avisar_previo(fw.r, &s).con("decirle el canal al firmware de vela")?;
        } else {
            vela::descifrar_gestion(fw.r, chip);
        }
        let puestas = self.conexion.claves_puestas();
        vela::mandar(&mut fw, que, propia, punto, &puestas)?;
        fw.ahorro(0, true)?;
        vela::parar_entrega(fw.r, chip)?;
        let guarda = vela::guarda_recepcion(chip, self.imagen.numero);
        if guarda {
            fw.ordenes.recepcion_en_vela(fw.r, chip, true)?;
        }
        vela::preparar_mac(fw.r, chip, guarda)?;
        vela::abrir_recepcion(fw.r, chip)?;
        Bus::parar(fw.r, chip);
        vela::conservar(fw.r, chip, true)?;
        self.regs.bus.velar(true).map(drop)
    }

    /// Saca al chip de D3 y dice por qué se volvió. Queda por arrancarlo.
    fn dejar_vela(&mut self) -> Result<String, Fallo> {
        let la_levanto = self.regs.bus.velar(false)?;
        vela::conservar(&mut self.regs, self.par.chip, false)?;
        let causa = vela::causa(&mut self.regs, self.par.chip, self.imagen.numero);
        let causa = match causa {
            Ok(c) => c.to_string(),
            Err(f) => f.texto,
        };
        Ok(match la_levanto {
            true => format!("el wifi despertó al equipo: {}", causa),
            false => format!("velaba y no despertó al equipo (causa anotada: {})", causa),
        })
    }

    fn sintonia_de(&self, canal: &Canal) -> Result<Sintonia, Fallo> {
        let s = Sintonia::de(canal)?;
        if s.ancho > self.par.chip.ancho_maximo() {
            return Err(Fallo::no_soportado("anchos de más de 80 MHz en este chip"));
        }
        Ok(s)
    }

    fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let s = self.sintonia_de(canal)?;
        let reparto = match self.partido {
            Some(otro) => Some(phy::Reparto { banda: 0, anchos: [s.ancho, self.sintonia_de(&otro)?.ancho] }),
            None => None,
        };
        let Some(e) = &mut self.encendido else {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        };
        match &e.canalizador {
            Canalizador::Ax(sintonizador) => {
                sintonizador.sintonizar(&mut self.regs, self.par.chip, &s, &mut e.ordenes, true)?;
            }
            Canalizador::Be { base: BandaBase::R8922a(ganancias), .. } => {
                phy::sintonizar(&mut self.regs, ganancias, &self.fabrica, &s, self.corte, reparto)?;
            }
            Canalizador::Be { base: BandaBase::R8922d(banda), .. } => {
                let fcc = self.tablas.es_fcc(self.pais);
                be::d::phy::sintonizar(&mut self.regs, banda, &self.fabrica, &s, fcc)?;
            }
        }
        self.canal = *canal;
        self.poner_potencia()?;
        self.sin_calibrar = self.recorriendo;
        self.calibrar_canal(&s)
    }

    /// Pone el canal en la segunda banda base, con la radio ya repartida.
    fn sintonizar_segundo(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let s = self.sintonia_de(canal)?;
        let anchos = [self.sintonia_de(&self.canal)?.ancho, s.ancho];
        let Some(Encendido { canalizador: Canalizador::Be { base: BandaBase::R8922a(ganancias), .. }, .. }) = &self.encendido else {
            return Err(Fallo::no_soportado("una segunda banda base en este chip"));
        };
        let reparto = Some(phy::Reparto { banda: 1, anchos });
        phy::sintonizar(&mut self.regs, ganancias, &self.fabrica, &s, self.corte, reparto)?;
        self.partido = Some(*canal);
        self.poner_potencia()?;
        self.calibrar_be(&s, 1);
        Ok(())
    }

    /// Dos enlaces a la vez: el 8922A por PCIe, con sus dos cadenas y un
    /// firmware que sabe calibrarlos.
    fn dos_posibles(&self) -> bool {
        self.par.chip == Chip::R8922a
            && self.regs.via() == Via::Pcie
            && self.cadenas.tx >= 2
            && self.cadenas.rx >= 2
            && self.imagen.numero >= rfk::VERSION_MINIMA
    }

    fn es_segundo(&self, contexto: u8) -> bool {
        contexto == CONTEXTO_SEGUNDO && self.conexion.interfaz().is_some_and(|i| i.multienlace)
    }

    /// Reparte la radio entre las dos bandas base y pone en marcha el segundo
    /// enlace.
    fn encender_dos(&mut self) -> Result<(), Fallo> {
        let Some(&(_, canal)) = self.contextos.iter().find(|c| c.0 == CONTEXTO_SEGUNDO) else {
            return Err(Fallo::nuevo(Causa::Argumento, "el segundo enlace no tiene canal"));
        };
        self.partido = Some(canal);
        let primero = self.canal;
        self.sintonizar(&primero)?;
        self.sintonizar_segundo(&canal)?;
        self.en_red(|c, fw, m| c.encender_segundo(fw, m))?;
        self.filtro_del_chip()
    }

    /// Si el segundo enlace deja de oírse, se suelta solo él y la conexión sigue
    /// por el primero.
    fn vigilar_segundo(&mut self) {
        let Some((visto, senal)) = self.segundo_oido else { return };
        if !self.conexion.segundo_activo() {
            self.segundo_oido = None;
        } else if self.recorriendo || self.conexion.dormido() {
            // Sin escuchar no se le puede echar en falta.
            self.segundo_oido = Some((monotonico(), senal));
        } else if monotonico().saturating_sub(visto) > SILENCIO_DE_UN_ENLACE {
            self.segundo_oido = None;
            self.anotar("se dejó de oír el segundo enlace: se sigue con el primero".to_string());
            if let Err(f) = self.un_solo_enlace() {
                self.anotar(format!("soltar el segundo enlace: {}", f.texto));
            }
        }
    }

    /// Vuelve a un solo enlace: el segundo sale del firmware y la primera banda
    /// base recupera las dos cadenas.
    fn un_solo_enlace(&mut self) -> Result<(), Fallo> {
        self.segundo_oido = None;
        if self.encendido.is_none() {
            return Ok(());
        }
        if self.conexion.segundo_activo() {
            self.en_red(|c, fw, m| c.apagar_segundo(fw, m))?;
        }
        if self.partido.take().is_some() {
            let primero = self.canal;
            self.sintonizar(&primero)?;
            self.filtro_del_chip()?;
        }
        Ok(())
    }

    /// Dice al punto que el segundo enlace está despierto: al asociarse empieza
    /// dormido.
    fn avisar_despierto(&mut self) {
        let Some((trama, estacion, enlace, interfaz)) = self.conexion.aviso_del_segundo() else { return };
        let mut envio = Envio::nuevo(&trama, Formato::Dot11, interfaz);
        envio.enlace = Some(enlace);
        envio.estacion = Some(estacion);
        envio.acceso = Acceso::Voz;
        if let Err(e) = self.transmitir(&envio) {
            self.anotar(format!("avisar al punto por el segundo enlace: {}", e.texto()));
        }
    }

    fn calibrar_canal(&mut self, s: &Sintonia) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            self.calibrar_be(s, 0);
            return Ok(());
        }
        let Some(e) = &mut self.encendido else {
            return Ok(());
        };
        self.predistorsion = calibracion::en_el_canal(&mut self.regs, self.par.chip, &mut e.ordenes, s, self.fabrica.rfe, self.lazo.as_mut(), self.corte, !self.sin_calibrar)
            .con("calibrar el canal")?;
        Ok(())
    }

    /// Las calibraciones que se saltaron mientras se recorrían canales.
    fn calibrar_lo_pendiente(&mut self) -> Result<(), Fallo> {
        if !self.sin_calibrar {
            return Ok(());
        }
        let s = Sintonia::de(&self.canal)?;
        self.sin_calibrar = false;
        self.calibrar_canal(&s)
    }

    /// Recalcula las potencias del canal puesto; apagada no hay nada que hacer.
    fn poner_potencia(&mut self) -> Result<(), Fallo> {
        if self.encendido.is_none() {
            return Ok(());
        }
        let s = Sintonia::de(&self.canal)?;
        let pedido = Pedido {
            pais: self.pais,
            primario_mhz: self.canal.primario,
            permitidos: &self.permitidos,
            del_usuario: self.potencia_del_usuario,
            chip: self.par.chip,
            corte: self.corte,
        };
        if self.par.chip.es_be() {
            potencia::poner_be(&mut self.regs, &self.tablas, &s, &pedido, 0)?;
            if let Some(otro) = self.partido {
                let s = Sintonia::de(&otro)?;
                let pedido = Pedido { primario_mhz: otro.primario, ..pedido };
                potencia::poner_be(&mut self.regs, &self.tablas, &s, &pedido, 1)?;
            }
            return Ok(());
        }
        potencia::poner(&mut self.regs, &self.tablas, &s, &pedido)
    }

    fn medio(&self) -> Medio {
        Medio {
            cadenas: self.cadenas,
            banda: self.canal.banda,
            ancho: ancho_de(self.canal.ancho),
            segundo: self.partido.map(|c| (c.banda, ancho_de(c.ancho))),
            seguro: self.fabrica.arranque_seguro,
            por_usb: self.regs.via() != Via::Pcie,
        }
    }

    /// Hace algo sobre la red propia, que necesita mandar órdenes al firmware.
    fn en_red<T>(
        &mut self,
        que: impl FnOnce(&mut Conexion, &mut Firmware<'_>, &Medio) -> Result<T, Fallo>,
    ) -> Result<T, Fallo> {
        if self.ausente {
            return Err(Fallo::nuevo(Causa::Ausente, "el chip ya no está"));
        }
        if self.suspendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está suspendido"));
        }
        let medio = self.medio();
        let dormia = self.conexion.dormido();
        let Some(e) = &mut self.encendido else {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        };
        let mut fw = Firmware { r: &mut self.regs, par: self.par, ordenes: &mut e.ordenes };
        let v = que(&mut self.conexion, &mut fw, &medio)?;
        self.tras_ahorro(dormia)?;
        self.regs.comprobar("llevar la red")?;
        Ok(v)
    }

    fn red_para_bluetooth(&self) -> Option<Red> {
        let (punto, conectada, _, clientes) = self.conexion.resumen()?;
        let s = Sintonia::de(&self.canal).ok()?;
        let banda = if s.seis { 2 } else { u8::from(s.cinco) };
        Some(Red { punto, conectada, clientes, banda, ancho: s.ancho, canal: s.central })
    }

    /// Le dice al firmware qué turnos tocan según lo que hacen los dos.
    fn seguir_bluetooth(&mut self, red: Option<Red>) -> Result<(), Fallo> {
        let (rx, tx) = (self.cuentas.rx_bytes, self.cuentas.tx_bytes);
        let (antes_rx, antes_tx) = core::mem::replace(&mut self.trafico, (rx, tx));
        let (rx, tx) = (rx.wrapping_sub(antes_rx), tx.wrapping_sub(antes_tx));
        let asocia = self.conexion.resumen().is_some_and(|(_, _, a, _)| a);
        let actividad = if self.recorriendo {
            Actividad::Recorre
        } else if asocia {
            Actividad::Asocia
        } else if rx.saturating_add(tx) > 125_000 {
            // Más de un megabit por segundo.
            Actividad::Ocupada { subida: tx > rx }
        } else {
            Actividad::Ociosa
        };
        // Dormido solo se está sin Bluetooth conectado: no hay nada que poner.
        if self.suspendida || self.conexion.dormido() {
            return Ok(());
        }
        let Some(e) = &mut self.encendido else { return Ok(()) };
        self.bluetooth.seguir(&mut self.regs, &mut e.ordenes, self.par, red.as_ref(), actividad)?;
        self.regs.comprobar("repartir con el Bluetooth")
    }

    /// Lo que el 8922D necesita al entrar o salir del ahorro.
    fn tras_ahorro(&mut self, dormia: bool) -> Result<(), Fallo> {
        if dormia == self.conexion.dormido() {
            return Ok(());
        }
        let Some(Encendido { ordenes, canalizador: Canalizador::Be { base: BandaBase::R8922d(banda), .. } }) =
            &mut self.encendido
        else {
            return Ok(());
        };
        let canal = Sintonia::de(&self.canal)?;
        if dormia {
            // La red propia es siempre el MACID 0.
            return be::d::ahorro::despertar(&mut self.regs, self.par, ordenes, banda, &canal, 0);
        }
        let red = be::d::ahorro::Red {
            fabrica: &self.fabrica,
            canal,
            color: self.conexion.color(),
            fcc: self.tablas.es_fcc(self.pais),
            senal: self.conexion.mas_debil(),
            version: self.imagen.numero,
        };
        be::d::ahorro::dormir(&mut self.regs, self.par, ordenes, banda, &red)
    }

    fn filtro_del_chip(&mut self) -> Result<(), Fallo> {
        let modo = self.conexion.interfaz().map(|i| i.modo);
        let be = self.par.chip.es_be();
        aplicar_filtro(&mut self.regs, be, &self.filtro, modo, self.recorriendo, 0)?;
        if self.partido.is_some() {
            aplicar_filtro(&mut self.regs, be, &self.filtro, modo, self.recorriendo, SEGUNDO_MAC)?;
        }
        Ok(())
    }

    /// Convierte los avisos de entrega en lo que espera el servicio.
    fn contar(&mut self, n: &mut Novedades) {
        for e in self.por_contar.drain(..) {
            if !e.acusada {
                self.cuentas.tx_errores += 1;
            }
            if e.para.marca != 0 {
                n.enviadas.push(Enviada {
                    marca: e.para.marca,
                    estacion: e.para.estacion,
                    acusada: e.acusada,
                    tramas: 1,
                    acusadas: u16::from(e.acusada),
                    ..Enviada::default()
                });
            }
        }
    }

    /// Apaga y vuelve a encender el chip tras una caída.
    fn rearrancar(&mut self, motivo: String, n: &mut Novedades) {
        self.anotar(motivo.clone());
        if let Err(f) = self.detener() {
            self.anotar(format!("apagar tras la caída: {}", f.texto));
        }
        match self.arrancar() {
            Ok(()) => n.eventos.push(Evento::Rearrancado { motivo }),
            Err(f) => {
                self.anotar(format!("volver a arrancar el chip: {}", f.texto));
                self.ausente = true;
            }
        }
        self.contar(n);
    }

    /// El chip avisó de un fallo suyo: se hace lo que pide su nivel, y
    /// arrancar entero queda para cuando no basta.
    fn atender_averia(&mut self, nivel: Nivel, codigo: u32, n: &mut Novedades) {
        let chip = self.par.chip;
        let retrato = averias::retrato(&mut self.regs, chip, codigo);
        match nivel {
            Nivel::Leve => self.anotar(format!("el chip corrigió solo un fallo suyo ({retrato})")),
            Nivel::Suelto => self.anotar(format!("aviso de fallo sin tratamiento ({retrato})")),
            Nivel::Previo | Nivel::Reiniciar => {
                self.anotar(format!("fallo del MAC: se reinicia su envío y recepción ({retrato})"));
                if self.conexion.dormido()
                    && let Err(f) = self.en_red(|c, fw, _| c.despertar(fw))
                {
                    self.anotar(format!("despertar para recuperar: {}", f.texto));
                }
                let previo = nivel == Nivel::Previo;
                match averias::reiniciar(&mut self.regs, chip, previo, &mut self.por_contar) {
                    Ok(()) => n.hay_lugar |= core::mem::take(&mut self.sin_lugar),
                    Err(f) => self.rearrancar(format!("no se pudo reiniciar el envío y la recepción: {}", f.texto), n),
                }
            }
            Nivel::Entero => self.rearrancar(format!("el firmware se cayó ({retrato})"), n),
        }
    }

    /// Reparte lo recibido: lo que llega en `bloques` y lo que se apartó al
    /// esperar una calibración.
    fn repartir(&mut self, bloques: Vec<Vec<u8>>, n: &mut Novedades) {
        let mut todos = core::mem::take(&mut self.apartados.bloques);
        todos.extend(bloques);
        self.por_contar.append(&mut self.apartados.entregas);
        let mut pendientes = Vec::new();
        for b in &todos {
            self.bloque(b, &mut pendientes, n);
        }
        n.tramas.extend(pendientes.into_iter().map(|(_, t)| t));
        self.contar(n);
        for t in &n.tramas {
            self.cuentas.rx_tramas += 1;
            self.cuentas.rx_bytes += t.datos.len() as u64;
            if t.marcas & recibida::FCS_MAL != 0 {
                self.cuentas.rx_errores += 1;
            }
        }
    }

    fn bloque(&mut self, bloque: &[u8], pendientes: &mut Vec<((u8, u8), Trama)>, n: &mut Novedades) {
        let be = self.par.chip.es_be();
        let de_be = be.then(|| paquetes_be(bloque, self.regs.via() == Via::Usb));
        let de_ax = (!be).then(|| Paquetes(bloque));
        for p in de_be.into_iter().flatten().chain(de_ax.into_iter().flatten()) {
            match p.tipo {
                TRAMA => {
                    let mhz = self.partido.filter(|_| p.banda == 1).map_or(self.canal.primario, |c| c.primario);
                    if let Some(mut t) = p.trama(mhz) {
                        let interfaz = self.conexion.interfaz();
                        t.interfaz = interfaz.map(|i| i.id);
                        if interfaz.is_some_and(|i| i.multienlace) {
                            t.enlace = self.conexion.enlace_de(p.banda);
                        }
                        pendientes.push(((p.banda, p.ppdu), t));
                    }
                }
                // El informe llega después de sus tramas y les pone la señal.
                INFORME => {
                    if let Some((senal, antenas)) = p.senal() {
                        // Cada banda base numera las suyas.
                        let (de_esta, quedan): (Vec<_>, Vec<_>) =
                            pendientes.drain(..).partition(|((banda, _), _)| *banda == p.banda);
                        *pendientes = quedan;
                        for ((_, ppdu), mut t) in de_esta {
                            if ppdu == p.ppdu {
                                t.senal = senal;
                                t.senal_antena = antenas;
                                self.conexion.oido(&t.datos, senal);
                                if senal != 0 && self.conexion.es_baliza_del_segundo(&t.datos) {
                                    let nueva = i16::from(senal) * 8;
                                    let antes = self.segundo_oido.map_or(nueva, |(_, v)| v);
                                    let suave = antes.saturating_add((nueva - antes) / 8);
                                    self.segundo_oido = Some((monotonico(), suave));
                                }
                            }
                            n.tramas.push(t);
                        }
                    }
                }
                C2H => {
                    let leer = if self.par.chip == Chip::R8922a { informe_de_entrega_be } else { informe_de_entrega };
                    if let Some((numero, acusada)) = leer(p.datos) {
                        self.regs.bus.informe_usb(numero, acusada, &mut self.por_contar);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Qué se deja pasar: cada condición quitada es un tipo más de trama que llega.
fn aplicar_filtro(
    r: &mut Regs<Bus>,
    be: bool,
    filtro: &Filtro,
    modo: Option<Modo>,
    recorriendo: bool,
    mac: u32,
) -> Result<(), Fallo> {
    // Coincidencia de la dirección propia, de difusión y de grupo, las dos de
    // la memoria de direcciones y la comprobación de balizas.
    const PROPIA: u32 = 1 << 1;
    const DIFUSION: u32 = 1 << 2;
    const GRUPO: u32 = 1 << 3;
    const EN_MEMORIA: u32 = 1 << 4 | 1 << 5;
    const BALIZAS: u32 = 1 << 7;
    let (registro, mut v) = if be { (0x1_1420 + mac, be::mac::FILTRO) } else { (0xce20, FILTRO_RECEPCION) };
    if modo == Some(Modo::Monitor) {
        v &= !(PROPIA | DIFUSION | GRUPO | EN_MEMORIA | BALIZAS);
        v |= 1;
    }
    // Un punto de acceso oye las sondas de quien todavía no conoce.
    if modo == Some(Modo::PuntoAcceso) || filtro.sondas {
        v &= !EN_MEMORIA;
    }
    if recorriendo || filtro.otras_balizas {
        v &= !(BALIZAS | DIFUSION | PROPIA);
    }
    if filtro.ajenas {
        v &= !(PROPIA | EN_MEMORIA);
    }
    if filtro.todos_los_grupos {
        v &= !GRUPO;
    }
    if filtro.fcs_mal {
        v |= 1 << 11;
    }
    // Los bits 16 a 21 son el largo máximo, que se conserva.
    let largo = r.l32(registro) & 0x003f_0000;
    r.e32(registro, v & !0x003f_0000 | largo);
    r.comprobar("poner el filtro de recepción")
}

impl Comun for Radio {
    fn describir(&self) -> String {
        format!(
            "{} corte {}, placa {:#04x}, firmware {}\nradio {}, {}\nrecibidas {} ({} mal), {} paquetes perdidos en el bus",
            self.par.nombre,
            self.corte,
            self.fabrica.rfe,
            self.imagen.version,
            if self.encendido.is_some() { "encendida" } else { "apagada" },
            self.canal.texto(),
            self.cuentas.rx_tramas,
            self.cuentas.rx_errores,
            self.regs.bus.errores(),
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.clone()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut hecho = Vec::new();
        self.estaba_encendida = self.encendido.is_some();
        let vela = self.despertar.take();
        if self.estaba_encendida && !self.ausente {
            if let Some(que) = vela {
                match self.velar(&que) {
                    Ok(()) => {
                        self.en_vela = true;
                        self.suspendida = true;
                        hecho.push("sigue unida a la red para despertar al equipo".to_string());
                        return hecho;
                    }
                    Err(f) => hecho.push(format!("no quedó esperando para despertar al equipo: {}", f.texto)),
                }
            }
            match self.detener() {
                Ok(()) => hecho.push("radio apagada".to_string()),
                Err(f) => hecho.push(format!("apagar la radio: {}", f.texto)),
            }
        }
        self.suspendida = true;
        hecho
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.suspendida = false;
        if let Err(f) = self.regs.bus.tomar_tarjeta() {
            self.ausente = true;
            return Err(f);
        }
        let mut notas = Vec::new();
        if core::mem::take(&mut self.en_vela) {
            // En D3 no se llega a los registros: primero se sale.
            match self.dejar_vela() {
                Ok(n) => notas.push(n),
                Err(f) => notas.push(format!("al dejar de velar: {}", f.texto)),
            }
            if let Err(f) = self.detener() {
                notas.push(format!("apagar el firmware de vela: {}", f.texto));
            }
        }
        if self.regs.l32(0x00f0) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::nuevo(Causa::Ausente, "el chip no responde al reanudar"));
        }
        let _ = self.regs.comprobar("leer al reanudar");
        let estaba = core::mem::take(&mut self.estaba_encendida);
        if estaba {
            self.arrancar()?;
            notas.push("el chip se volvió a encender en el canal que tenía".to_string());
        }
        Ok(Reanudacion { retomado: estaba, perdidas: 0, notas })
    }
}

impl ControladorWifi for Radio {
    fn despertar_con(&mut self, que: &Despertar) -> Result<(), Fallo> {
        self.despertar = None;
        if *que == Despertar::default() {
            return Ok(());
        }
        if !self.sabe_velar {
            return Err(Fallo::no_soportado("despertar al equipo con este chip, bus o firmware"));
        }
        let (propia, _) = self.conexion.velable()?;
        vela::validar(que, propia)?;
        self.despertar = Some(que.clone());
        Ok(())
    }

    fn chip(&self) -> String {
        format!("{} (corte {}, firmware {})", self.par.nombre, self.corte, self.imagen.version)
    }

    fn mac(&self) -> Mac {
        self.fabrica.mac
    }

    fn capacidades(&self) -> Capacidades {
        let pais = self.fabrica.pais;
        let mut c = Capacidades {
            pais: pais.iter().all(u8::is_ascii_uppercase).then_some(pais),
            ..capacidades::de_radio(
                self.cadenas,
                Alcance {
                    seis: matches!(self.par.chip, Chip::R8852c | Chip::R8922a | Chip::R8922d),
                    be: self.par.chip.es_be(),
                    a_160: self.par.chip.ancho_maximo() >= 3,
                    sin_ng16: matches!((self.par.chip, self.corte), (Chip::R8852a, 1) | (Chip::R8852b, 0)),
                    qam_4096: self.qam_4096,
                    dos_enlaces: self.dos_posibles(),
                },
            )
        };
        if self.sabe_velar {
            c.sabe |= sabe::DESPERTAR;
            c.descarga |= descarga_wifi::GRUPO_DORMIDO;
        }
        c
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        if self.suspendida {
            return Err(Fallo::nuevo(Causa::Suspendido, "el chip está suspendido"));
        }
        if self.encendido.is_some() {
            return Ok(());
        }
        self.arrancar()
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if self.encendido.is_none() {
            return Ok(());
        }
        self.contextos.clear();
        self.detener()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Novedades {
        let mut n = Novedades::default();
        if self.encendido.is_none() || self.suspendida {
            return n;
        }
        let mut bloques = Vec::new();
        let [id, ..] = paquete.datos;
        match self.regs.bus.atender(numero, id, &mut bloques, &mut self.por_contar) {
            Ok(lugar) => {
                if lugar {
                    n.hay_lugar = core::mem::take(&mut self.sin_lugar);
                }
            }
            Err(f) => self.anotar(format!("recoger lo recibido: {}", f.texto)),
        }
        self.repartir(bloques, &mut n);
        n
    }

    fn revisar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.ausente || self.suspendida {
            return n;
        }
        if self.regs.bus.ausente() {
            self.ausente = true;
            return n;
        }
        if self.encendido.is_none() {
            self.contar(&mut n);
            return n;
        }
        if let Some((nivel, codigo)) = averias::aviso(&mut self.regs, self.par.chip) {
            self.atender_averia(nivel, codigo, &mut n);
            if self.encendido.is_none() {
                return n;
            }
        }
        let atascado = self.regs.bus.envejecer(&mut self.por_contar);
        if self.regs.bus.recupero_lugar() {
            n.hay_lugar = core::mem::take(&mut self.sin_lugar);
        }
        self.repartir(Vec::new(), &mut n);
        if let Some(aviso) = self.lazo.as_mut().and_then(|l| l.alineado.aviso.take()) {
            self.anotar(aviso);
        }
        // Con turnos que protegen al wifi con tramas nulas no se duerme.
        let red = self.red_para_bluetooth();
        self.conexion.sin_dormir = self.bluetooth.mirar(&mut self.regs, red.as_ref());
        if self.conexion.sin_dormir
            && self.conexion.dormido()
            && let Err(f) = self.en_red(|c, fw, _| c.despertar(fw))
        {
            self.anotar(format!("salir del ahorro por el Bluetooth: {}", f.texto));
        }
        if let Err(f) = self.en_red(|c, fw, _| c.revisar(fw)) {
            self.anotar(format!("revisar la red: {}", f.texto));
        }
        if let Err(f) = self.seguir_bluetooth(red) {
            self.anotar(format!("reparto con el Bluetooth: {}", f.texto));
        }
        if self.encendido.is_some() && !self.recorriendo {
            let ancho = self.medio().ancho;
            calibracion::ajustar_ganancia(&mut self.regs, self.par.chip, self.corte, ancho, self.conexion.mas_debil(), 0);
            if let (Some((_, senal)), Some((_, ancho))) = (self.segundo_oido, self.medio().segundo) {
                let senal = Some((senal / 8) as i8);
                calibracion::ajustar_ganancia(&mut self.regs, self.par.chip, self.corte, ancho, senal, 1);
            }
            if let Some(curva) = &self.predistorsion
                && let Err(f) = dpd::seguir(&mut self.regs, self.par.chip, curva)
            {
                self.anotar(f.texto);
            }
        }
        if !self.recorriendo
            && !self.conexion.dormido()
            && let Some(Encendido { canalizador: Canalizador::Be { base: BandaBase::R8922d(banda), .. }, .. }) =
                &mut self.encendido
            && let Err(f) = banda.seguir_oscilador(&mut self.regs)
        {
            self.anotar(f.texto);
        }
        self.vigilar_segundo();
        if atascado {
            self.rearrancar("una cola de envío se atascó".to_string(), &mut n);
        }
        n
    }

    fn transmitir(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        if self.suspendida {
            return Err(ErrorTx::Suspendido);
        }
        if self.encendido.is_none() {
            return Err(ErrorTx::Desconocida);
        }
        let segundo = self.partido.filter(|_| envio.enlace.is_some() && envio.enlace == self.conexion.enlace_de(1));
        if envio.fuera_de_canal.is_some_and(|f| f != segundo.map_or(self.canal.primario, |c| c.primario)) {
            return Err(ErrorTx::NoSoportado);
        }
        let medio = self.medio();
        // Para enviar datos hay que estar despierto.
        if self.conexion.dormido() {
            if let Err(f) = self.en_red(|c, fw, _| c.despertar(fw)) {
                self.anotar(format!("despertar para enviar: {}", f.texto));
                return Err(ErrorTx::Ausente);
            }
        }
        let destino = self.conexion.destino(&medio, envio)?;
        let chip = self.par.chip;
        let d = envio::preparar(envio, chip, self.regs.via(), &destino)?;
        let para = Marca { marca: envio.marca, estacion: envio.estacion };
        match self.regs.bus.enviar(chip, &d, envio.datos, para) {
            Ok(()) => {
                self.cuentas.tx_tramas += 1;
                self.cuentas.tx_bytes += envio.datos.len() as u64;
                Ok(())
            }
            Err(f) => Err(match f.causa {
                Causa::Lleno => {
                    self.sin_lugar |= 1 << envio.acceso as u8;
                    ErrorTx::ColaLlena
                }
                Causa::Argumento => ErrorTx::Medida,
                Causa::NoSoportado => ErrorTx::NoSoportado,
                _ => {
                    self.anotar(format!("enviar una trama: {}", f.texto));
                    ErrorTx::Ausente
                }
            }),
        }
    }

    fn vaciar(&mut self, _interfaz: u8, _tirar: bool) {
        if self.encendido.is_some() {
            if let Err(f) = self.regs.bus.vaciar(&mut self.por_contar) {
                self.anotar(format!("vaciar las colas de envío: {}", f.texto));
            }
        }
    }

    fn poner_interfaz(&mut self, interfaz: &Interfaz) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.poner_interfaz(fw, m, interfaz))?;
        self.filtro_del_chip()
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        if self.encendido.is_none() {
            return Ok(());
        }
        self.en_red(|c, fw, m| c.quitar_interfaz(fw, m, id))?;
        if self.partido.is_some() {
            self.un_solo_enlace()?;
        }
        self.filtro_del_chip()
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.configurar_enlace(fw, m, interfaz, enlace, cambios))
    }

    fn estacion(&mut self, estacion: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.estacion(fw, m, estacion, estado))?;
        if self.partido.is_some() && !self.conexion.segundo_activo() {
            self.un_solo_enlace()?;
        }
        Ok(())
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.quitar_estacion(fw, m, id))?;
        if self.partido.is_some() && !self.conexion.segundo_activo() {
            self.un_solo_enlace()?;
        }
        Ok(())
    }

    /// Si el segundo no se puede poner en marcha queda dicho y se sigue con
    /// uno: el punto lo da por dormido mientras no se le hable por él.
    fn activar_enlaces(&mut self, interfaz: u8, enlaces: u16) -> Result<(), Fallo> {
        if !self.en_red(|c, _, _| c.quiere_segundo(interfaz, enlaces))? {
            return self.un_solo_enlace();
        }
        if self.partido.is_some() {
            return Ok(());
        }
        match self.encender_dos() {
            Ok(()) => self.avisar_despierto(),
            Err(f) => {
                self.anotar(format!("no se usa el segundo enlace: {}", f.texto));
                self.un_solo_enlace()?;
            }
        }
        Ok(())
    }

    fn poner_clave(&mut self, clave: &Clave) -> Result<UsoClave, Fallo> {
        self.en_red(|c, fw, _| c.poner_clave(fw, clave))
    }

    fn quitar_clave(&mut self, interfaz: u8, estacion: Option<u16>, _enlace: u8, indice: u8) -> Result<(), Fallo> {
        self.en_red(|c, fw, _| c.quitar_clave(fw, interfaz, estacion, indice))
    }

    fn agregacion(&mut self, estacion: u16, tid: u8, que: AccionBa) -> Result<u16, Fallo> {
        self.en_red(|c, fw, _| c.agregacion(fw, estacion, tid, que))
    }

    fn ahorro(&mut self, interfaz: u8, como: &Ahorro) -> Result<(), Fallo> {
        self.en_red(|c, fw, _| c.ahorro(fw, interfaz, como))
    }

    fn fijar_baliza(&mut self, interfaz: u8, _enlace: u8, baliza: Option<&Baliza>) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.fijar_baliza(fw, m, interfaz, baliza))
    }

    fn fijar_tim(&mut self, _interfaz: u8, aid: u16, hay: bool) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.fijar_tim(fw, m, aid, hay))
    }

    fn tsf(&mut self, interfaz: u8) -> Option<u64> {
        if self.encendido.is_none() || self.conexion.interfaz().is_none_or(|i| i.id != interfaz) {
            return None;
        }
        puerto::tsf(&mut self.regs, self.par.chip.es_be())
    }

    fn fijar_region(&mut self, region: &Region) -> Result<(), Fallo> {
        self.pais = region.pais;
        self.permitidos = region.canales.clone();
        self.poner_potencia()
    }

    fn fijar_potencia(&mut self, _interfaz: u8, dbm: i8) -> Result<(), Fallo> {
        self.potencia_del_usuario = Some(dbm);
        self.poner_potencia()
    }

    fn recorriendo(&mut self, _interfaz: u8, si: bool) {
        self.recorriendo = si;
        if self.encendido.is_some() {
            if let Err(f) = self.filtro_del_chip() {
                self.anotar(format!("cambiar el filtro para buscar: {}", f.texto));
            }
            if !si && let Err(f) = self.calibrar_lo_pendiente() {
                self.anotar(f.texto);
            }
        }
    }

    fn poner_contexto(&mut self, id: u8, canal: &Canal) -> Result<(), Fallo> {
        if !self.es_segundo(id) {
            self.sintonizar(canal)?;
        } else if self.partido.is_some() {
            self.sintonizar_segundo(canal)?;
        } else {
            self.sintonia_de(canal)?;
        }
        match self.contextos.iter_mut().find(|c| c.0 == id) {
            Some(c) => c.1 = *canal,
            None => self.contextos.push((id, *canal)),
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|c| c.0 != id);
        if self.es_segundo(id) {
            return Ok(());
        }
        match self.contextos.iter().rev().find(|c| !self.es_segundo(c.0)) {
            Some(&(_, canal)) if canal != self.canal => self.sintonizar(&canal),
            _ => Ok(()),
        }
    }

    fn ligar_contexto(&mut self, _interfaz: u8, enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let Some(id) = contexto else {
            self.conexion.ligar(enlace, None);
            return Ok(());
        };
        let Some(&(_, canal)) = self.contextos.iter().find(|c| c.0 == id) else {
            return Err(Fallo::nuevo(Causa::Argumento, "ese contexto de canal no está puesto"));
        };
        let segundo = self.es_segundo(id);
        self.conexion.ligar(enlace, Some(u8::from(segundo)));
        if segundo || canal == self.canal { Ok(()) } else { self.sintonizar(&canal) }
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        if self.encendido.is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        }
        self.filtro = *filtro;
        self.filtro_del_chip()
    }

    fn contadores(&self) -> Contadores {
        self.cuentas.clone()
    }
}

impl Drop for Radio {
    fn drop(&mut self) {
        if self.encendido.is_some() && !self.suspendida && !self.ausente {
            // Al soltar ya no hay a quién contar el fallo.
            let _ = self.detener();
        }
    }
}
