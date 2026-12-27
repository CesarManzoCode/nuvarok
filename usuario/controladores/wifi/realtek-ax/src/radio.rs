//! La interfaz de red de los chips cuyo canal se sabe sintonizar (8852B y
//! 8852BT): encender y apagar, cambiar de canal, enviar y recibir.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::wifi::{
    Ancho, Banda, Canal, CanalChip, Capacidades, CapacidadesBanda, Contadores, ControladorWifi, Envio, Enviada,
    ErrorTx, Evento, Filtro, Interfaz, Mac, Modo, Novedades, Reparto, Trama, limite, mhz_de, recibida, sabe,
};
use controlador::familias::{Comun, Reanudacion};
use realtek_wifi::Regs;

use crate::anillos::{Entrega, Marca};
use crate::archivo::{Archivo, Imagen};
use crate::chip::Parametros;
use crate::efuse::Fabrica;
use crate::envio::{self, Destino};
use crate::mac::FILTRO_RECEPCION;
use crate::ordenes::Ordenes;
use crate::recepcion::{C2H, INFORME, Paquetes, TRAMA, informe_de_entrega};
use crate::sintonia::{Ajuste, Sintonia, Sintonizador};
use crate::transporte::Bus;
use crate::{banda_base, calibracion, descarga, encendido, mac};

/// El canal en que se queda la radio mientras no se pida otro.
const PRIMERO: Canal =
    Canal { banda: Banda::G2, primario: 2412, ancho: Ancho::M20, centro: 2412, centro2: 0, perforado: 0 };

struct Encendido {
    ordenes: Ordenes,
    sintonizador: Sintonizador,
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
    interfaz: Option<Interfaz>,
    contextos: Vec<(u8, Canal)>,
    canal: Canal,
    filtro: Filtro,
    cuentas: Contadores,
    diario: Vec<String>,
    /// Avisos de entrega por contar en la siguiente vuelta.
    por_contar: Vec<Entrega>,
    /// Categorías que se quedaron sin lugar, un bit por cada una.
    sin_lugar: u8,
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
        Radio {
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
            interfaz: None,
            contextos: Vec::new(),
            canal: PRIMERO,
            filtro: Filtro::default(),
            cuentas: Contadores::default(),
            diario,
            por_contar: Vec::new(),
            sin_lugar: 0,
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
        banda_base::encender(r, self.par, &self.archivo, &mut ordenes, self.fabrica.rfe, corte).con("encender la radio")?;
        calibracion::al_encender(r, chip).con("calibrar la radio")?;
        let base = self.par.phycap_dir;
        let capacidades = |d: u32| {
            let i = (d as usize).checked_sub(base);
            i.and_then(|i| self.fabrica.capacidades.get(i)).copied().unwrap_or(0xff)
        };
        let ajuste = Ajuste::nuevo(self.fabrica.ganancia_rx, capacidades);
        let sintonizador = Sintonizador::nuevo(r, &self.archivo, ajuste, self.fabrica.rfe, corte)?;
        sintonizador.sintonizar(r, chip, &Sintonia::de(&self.canal)?, &mut ordenes, true).con("sintonizar el canal")?;
        calibracion::en_el_canal(r, chip, &mut ordenes).con("calibrar el canal")?;
        aplicar_filtro(r, &self.filtro, self.interfaz.is_some())?;
        r.bus.escuchar().con("empezar a recibir")?;
        Ok(Encendido { ordenes, sintonizador })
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
        self.sin_lugar = 0;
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
        e.sintonizador.sintonizar(&mut self.regs, self.par.chip, &s, &mut e.ordenes, true)?;
        self.canal = *canal;
        calibracion::en_el_canal(&mut self.regs, self.par.chip, &mut e.ordenes).con("calibrar el canal")?;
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

    fn bloque(&mut self, bloque: &[u8], pendientes: &mut Vec<(u8, Trama)>, n: &mut Novedades) {
        for p in Paquetes(bloque) {
            match p.tipo {
                TRAMA => {
                    if let Some(mut t) = p.trama(self.canal.primario) {
                        t.interfaz = self.interfaz.map(|i| i.id);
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

/// En monitor no se exige que las tramas sean para este equipo.
fn aplicar_filtro(r: &mut Regs<Bus>, filtro: &Filtro, monitor: bool) -> Result<(), Fallo> {
    let mut v = FILTRO_RECEPCION;
    if monitor {
        // Modo de escucha total: fuera las coincidencias de dirección y la
        // comprobación de balizas.
        v &= !(1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5 | 1 << 7);
        v |= 1;
    }
    if filtro.fcs_mal {
        v |= 1 << 11;
    }
    // Los bits 16 a 21 son el largo máximo, que se conserva.
    let largo = r.l32(0xce20) & 0x003f_0000;
    r.e32(0xce20, v & !0x003f_0000 | largo);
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
        format!("{} (corte {}, firmware {}; solo escucha)", self.par.nombre, self.corte, self.imagen.version)
    }

    fn mac(&self) -> Mac {
        self.fabrica.mac
    }

    fn capacidades(&self) -> Capacidades {
        let banda = |banda: Banda, tasas: u16| {
            let numeros: Vec<u8> = if banda == Banda::G5 {
                (36..=64).step_by(4).chain((100..=144).step_by(4)).chain((149..=177).step_by(4)).collect()
            } else {
                (1..=14).collect()
            };
            let canales = numeros
                .into_iter()
                .filter_map(|n| mhz_de(banda, n))
                .map(|mhz| CanalChip { mhz, potencia_max: 0, limites: limite::SOLO_ESCUCHAR })
                .collect();
            CapacidadesBanda { banda, canales, tasas, ..CapacidadesBanda::default() }
        };
        Capacidades {
            reparto: Reparto::Equipo,
            sabe: sabe::MONITOR,
            bandas: alloc::vec![banda(Banda::G2, 0x0fff), banda(Banda::G5, 0x0ff0)],
            antenas_tx: 3,
            antenas_rx: 3,
            mtu_maximo: 2304,
            ..Capacidades::default()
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
        self.interfaz = None;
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
        let mut pendientes = Vec::new();
        for b in &bloques {
            self.bloque(b, &mut pendientes, &mut n);
        }
        n.tramas.extend(pendientes.into_iter().map(|(_, t)| t));
        self.contar(&mut n);
        for t in &n.tramas {
            self.cuentas.rx_tramas += 1;
            self.cuentas.rx_bytes += t.datos.len() as u64;
            if t.marcas & recibida::FCS_MAL != 0 {
                self.cuentas.rx_errores += 1;
            }
        }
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
        self.contar(&mut n);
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
        if self.encendido.is_none() || self.interfaz.is_none_or(|i| i.id != envio.interfaz) {
            return Err(ErrorTx::Desconocida);
        }
        if envio.fuera_de_canal.is_some_and(|f| f != self.canal.primario) || envio.clave.is_some() {
            return Err(ErrorTx::NoSoportado);
        }
        let destino = Destino { tasa_baja: if self.canal.banda == Banda::G2 { 0 } else { 4 }, ..Destino::default() };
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
        if interfaz.modo != Modo::Monitor {
            return Err(Fallo::no_soportado(
                "ser estación o punto de acceso con este chip (el envío de tramas no está escrito; solo monitor)",
            ));
        }
        if self.encendido.is_none() {
            return Err(Fallo::nuevo(Causa::Argumento, "la radio está apagada"));
        }
        if self.interfaz.is_some_and(|i| i.id != interfaz.id) {
            return Err(Fallo::no_soportado("más de una interfaz a la vez"));
        }
        self.interfaz = Some(*interfaz);
        aplicar_filtro(&mut self.regs, &self.filtro, true)
    }

    fn quitar_interfaz(&mut self, id: u8) -> Result<(), Fallo> {
        if self.interfaz.is_none_or(|i| i.id != id) {
            return Err(Fallo::nuevo(Causa::Argumento, "esa interfaz no está puesta"));
        }
        self.interfaz = None;
        if self.encendido.is_some() {
            aplicar_filtro(&mut self.regs, &self.filtro, false)?;
        }
        Ok(())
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
        aplicar_filtro(&mut self.regs, &self.filtro, self.interfaz.is_some())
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
