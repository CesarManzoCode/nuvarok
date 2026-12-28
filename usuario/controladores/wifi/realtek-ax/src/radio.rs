//! La interfaz de red: encender y apagar, cambiar de canal, enviar y recibir,
//! y ser estación o punto de acceso. El encendido y la sintonía son distintos
//! en los 802.11ax y en los 802.11be.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{
    AccionBa, Ahorro, Ancho, Baliza, Banda, Canal, CanalPermitido, Capacidades, Clave, Contadores, ControladorWifi, Enlace, Envio,
    Enviada, ErrorTx, Estacion, EstadoEstacion, Evento, Filtro, Interfaz, Mac, Modo, Novedades, Region, Trama, UsoClave,
    recibida,
};
use controlador::familias::{Comun, Reanudacion};
use realtek_wifi::{Regs, Via};

use crate::anillos::{Entrega, Marca};
use crate::be::rfk::{Apartados, Calibrador, Lazo};
use crate::be::{self, phy};
use crate::archivo::{Archivo, Imagen};
use crate::capacidades::{self, Cadenas};
use crate::chip::{Chip, Parametros};
use crate::conexion::{Conexion, Medio};
use crate::potencia::{self, Pedido, Tablas};
use crate::tssi;
use crate::efuse::Fabrica;
use crate::envio;
use crate::mac::FILTRO_RECEPCION;
use crate::ordenes::Ordenes;
use crate::recepcion::{C2H, INFORME, Paquetes, TRAMA, informe_de_entrega, paquete_be};
use crate::red::Firmware;
use crate::sintonia::{Ajuste, Sintonia, Sintonizador};
use crate::transporte::Bus;
use crate::{banda_base, calibracion, coexistencia, descarga, dpd, encendido, mac, puerto};

/// 0: 2,4 GHz, 1: 5 y 2: 6.
fn banda_de(s: &Sintonia) -> u8 {
    if s.seis { 2 } else { u8::from(s.cinco) }
}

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
    filtro: Filtro,
    cuentas: Contadores,
    diario: Vec<String>,
    /// Avisos de entrega por contar en la siguiente vuelta.
    por_contar: Vec<Entrega>,
    /// Categorías que se quedaron sin lugar, un bit por cada una.
    sin_lugar: u8,
    /// Lo que llegó mientras se esperaba una calibración (802.11be).
    apartados: Apartados,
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
        Radio {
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
            recorriendo: false,
            sin_calibrar: false,
            contextos: Vec::new(),
            canal: PRIMERO,
            filtro: Filtro::default(),
            cuentas: Contadores::default(),
            diario,
            por_contar: Vec::new(),
            sin_lugar: 0,
            apartados: Apartados::default(),
            silicio: None,
        }
    }

    pub fn anotar(&mut self, texto: String) {
        if self.diario.len() >= 64 {
            self.diario.remove(0);
        }
        self.diario.push(texto);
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
        ordenes.ajustar_descarga(r, self.par)?;
        let (tx, rx) = ordenes.cadenas(r, chip).con("preguntar las cadenas de radio")?;
        let hay = banda_base::cadenas(chip);
        let de = |n: u8| if n == 0 { hay } else { n.min(hay) };
        self.cadenas = Cadenas { tx: de(tx), rx: de(rx) };
        banda_base::encender(r, self.par, &self.archivo, &mut ordenes, self.fabrica.rfe, corte).con("encender la radio")?;
        calibracion::al_encender(r, chip, self.fabrica.rfe).con("calibrar la radio")?;
        coexistencia::iniciar(r, chip, self.fabrica.rfe)?;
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
        self.predistorsion = calibracion::en_el_canal(r, chip, &mut ordenes, &s, self.fabrica.rfe, self.lazo.as_ref(), self.corte, true)
            .con("calibrar el canal")?;
        aplicar_filtro(r, false, &self.filtro, None, false)?;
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
            be::enlace::abrir(r)?;
            ordenes.ajustar_descarga(r, par)?;
            let ganancias = phy::encender(r, par, &self.archivo, &mut ordenes, &self.fabrica, corte)
                .con("encender la radio")?;
            coexistencia::iniciar_be(r, self.fabrica.rfe, corte)?;
            phy::sintonizar(r, &ganancias, &self.fabrica, &s, corte).con("sintonizar el canal")?;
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
        potencia::poner_be(r, &self.tablas, &s, &pedido)?;
        aplicar_filtro(r, true, &self.filtro, None, false)?;
        let mut calibrador = Calibrador {
            par,
            ordenes: &mut ordenes,
            apartados: &mut self.apartados,
            version: self.imagen.numero,
            corte,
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
    fn calibrar_be(&mut self, s: &Sintonia) {
        let Some(Encendido { ordenes, canalizador: Canalizador::Be { lazo, banda, .. } }) = &mut self.encendido else {
            return;
        };
        let mut calibrador = Calibrador {
            par: self.par,
            ordenes,
            apartados: &mut self.apartados,
            version: self.imagen.numero,
            corte: self.corte,
            silicio: self.silicio.map(|s| (s.aid, s.acv)),
        };
        // El 8922D quita sus correcciones en cualquier canal que recorra.
        let otra = core::mem::replace(banda, banda_de(s)) != banda_de(s) || self.par.chip == Chip::R8922d;
        let hecho = if !self.recorriendo {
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
        self.conexion.olvidar();
        self.regs.bus.abandonar(&mut self.por_contar);
        self.regs.bus.callar();
        Bus::parar(&mut self.regs, self.par.chip);
        let apagado = encendido::apagar(&mut self.regs, self.par.chip, self.corte);
        // Los fallos de registro que quedaran son de antes de apagar.
        let _ = self.regs.comprobar("apagar la radio");
        apagado
    }

    fn sintonizar(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let s = Sintonia::de(canal)?;
        let Some(e) = &mut self.encendido else {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        };
        match &e.canalizador {
            Canalizador::Ax(sintonizador) => {
                sintonizador.sintonizar(&mut self.regs, self.par.chip, &s, &mut e.ordenes, true)?;
            }
            Canalizador::Be { base: BandaBase::R8922a(ganancias), .. } => {
                phy::sintonizar(&mut self.regs, ganancias, &self.fabrica, &s, self.corte)?;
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

    fn calibrar_canal(&mut self, s: &Sintonia) -> Result<(), Fallo> {
        if self.par.chip.es_be() {
            self.calibrar_be(s);
            return Ok(());
        }
        let Some(e) = &mut self.encendido else {
            return Ok(());
        };
        self.predistorsion = calibracion::en_el_canal(&mut self.regs, self.par.chip, &mut e.ordenes, s, self.fabrica.rfe, self.lazo.as_ref(), self.corte, !self.sin_calibrar)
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
            return potencia::poner_be(&mut self.regs, &self.tablas, &s, &pedido);
        }
        potencia::poner(&mut self.regs, &self.tablas, &s, &pedido)
    }

    fn medio(&self) -> Medio {
        Medio {
            cadenas: self.cadenas,
            banda: self.canal.banda,
            ancho: match self.canal.ancho {
                Ancho::M40 => 1,
                Ancho::M80 => 2,
                _ => 0,
            },
            seguro: self.fabrica.arranque_seguro,
            por_usb: self.regs.via() == Via::Usb,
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
        aplicar_filtro(&mut self.regs, self.par.chip.es_be(), &self.filtro, modo, self.recorriendo)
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

    fn bloque(&mut self, bloque: &[u8], pendientes: &mut Vec<(u8, Trama)>, n: &mut Novedades) {
        // Los 802.11be traen un paquete por búfer.
        let be = self.par.chip.es_be();
        let unico = if be { paquete_be(bloque) } else { None };
        let varios = (!be).then(|| Paquetes(bloque));
        for p in unico.into_iter().chain(varios.into_iter().flatten()) {
            match p.tipo {
                TRAMA => {
                    if let Some(mut t) = p.trama(self.canal.primario) {
                        t.interfaz = self.conexion.interfaz().map(|i| i.id);
                        pendientes.push((p.ppdu, t));
                    }
                }
                // El informe llega después de sus tramas y les pone la señal.
                INFORME => {
                    if let Some((senal, antenas)) = p.senal() {
                        for (ppdu, mut t) in pendientes.drain(..) {
                            if ppdu == p.ppdu {
                                t.senal = senal;
                                t.senal_antena = antenas;
                                self.conexion.oido(&t.datos, senal);
                            }
                            n.tramas.push(t);
                        }
                    }
                }
                C2H => {
                    if let Some((numero, acusada)) = informe_de_entrega(p.datos) {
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
) -> Result<(), Fallo> {
    // Coincidencia de la dirección propia, de difusión y de grupo, las dos de
    // la memoria de direcciones y la comprobación de balizas.
    const PROPIA: u32 = 1 << 1;
    const DIFUSION: u32 = 1 << 2;
    const GRUPO: u32 = 1 << 3;
    const EN_MEMORIA: u32 = 1 << 4 | 1 << 5;
    const BALIZAS: u32 = 1 << 7;
    let (registro, mut v) = if be { (0x1_1420, be::mac::FILTRO) } else { (0xce20, FILTRO_RECEPCION) };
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
        if self.estaba_encendida && !self.ausente {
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
        if self.regs.l32(0x00f0) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::nuevo(Causa::Ausente, "el chip no responde al reanudar"));
        }
        let _ = self.regs.comprobar("leer al reanudar");
        let mut notas = Vec::new();
        let estaba = core::mem::take(&mut self.estaba_encendida);
        if estaba {
            self.arrancar()?;
            notas.push("el chip se volvió a encender en el canal que tenía".to_string());
        }
        Ok(Reanudacion { retomado: estaba, perdidas: 0, notas })
    }
}

impl ControladorWifi for Radio {
    fn chip(&self) -> String {
        format!("{} (corte {}, firmware {})", self.par.nombre, self.corte, self.imagen.version)
    }

    fn mac(&self) -> Mac {
        self.fabrica.mac
    }

    fn capacidades(&self) -> Capacidades {
        let pais = self.fabrica.pais;
        Capacidades {
            pais: pais.iter().all(u8::is_ascii_uppercase).then_some(pais),
            ..capacidades::de_radio(self.cadenas, matches!(self.par.chip, Chip::R8852c | Chip::R8922a | Chip::R8922d), self.par.chip.es_be())
        }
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
        let atascado = self.regs.bus.envejecer(&mut self.por_contar);
        self.repartir(Vec::new(), &mut n);
        if let Err(f) = self.en_red(|c, fw, _| c.revisar(fw)) {
            self.anotar(format!("revisar la red: {}", f.texto));
        }
        if self.encendido.is_some() && !self.recorriendo {
            let ancho = self.medio().ancho;
            calibracion::ajustar_ganancia(&mut self.regs, self.par.chip, self.corte, ancho, self.conexion.mas_debil());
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
        // El firmware avisa de que se cayó dejando el motivo en un registro.
        let caido = self.regs.l32(0x0164);
        if caido != 0 && caido != u32::MAX {
            let motivo = format!("el firmware se cayó (motivo {:#010x})", self.regs.l32(0x016c));
            self.rearrancar(motivo, &mut n);
        } else if atascado {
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
        if envio.fuera_de_canal.is_some_and(|f| f != self.canal.primario) {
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
        self.filtro_del_chip()
    }

    fn configurar_enlace(&mut self, interfaz: u8, enlace: &Enlace, cambios: u32) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.configurar_enlace(fw, m, interfaz, enlace, cambios))
    }

    fn estacion(&mut self, estacion: &Estacion, estado: EstadoEstacion) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.estacion(fw, m, estacion, estado))
    }

    fn quitar_estacion(&mut self, id: u16) -> Result<(), Fallo> {
        self.en_red(|c, fw, m| c.quitar_estacion(fw, m, id))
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
        self.sintonizar(canal)?;
        match self.contextos.iter_mut().find(|c| c.0 == id) {
            Some(c) => c.1 = *canal,
            None => self.contextos.push((id, *canal)),
        }
        Ok(())
    }

    fn quitar_contexto(&mut self, id: u8) -> Result<(), Fallo> {
        self.contextos.retain(|c| c.0 != id);
        match self.contextos.last() {
            Some(&(_, canal)) if canal != self.canal => self.sintonizar(&canal),
            _ => Ok(()),
        }
    }

    fn ligar_contexto(&mut self, _interfaz: u8, _enlace: u8, contexto: Option<u8>) -> Result<(), Fallo> {
        let Some(id) = contexto else { return Ok(()) };
        let Some(&(_, canal)) = self.contextos.iter().find(|c| c.0 == id) else {
            return Err(Fallo::nuevo(Causa::Argumento, "ese contexto de canal no está puesto"));
        };
        if canal == self.canal { Ok(()) } else { self.sintonizar(&canal) }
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
