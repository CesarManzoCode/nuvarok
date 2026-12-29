//! Lo que ven las clases de dentro (`ContextoClase`), la vista del árbol
//! (`EntradaUsb`) y el reparto de lo que terminó a cada manejador.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{modo_espera, senales};
use biblioteca::tiempo::Instante;
use biblioteca::Canal;
use usb::{EntradaUsb, EventoUsb, estado_entrada, fijar_texto, tipo_entrada, tipo_evento};

use super::{Controlador, Dispositivo, MAX_ERRORES_PERIODICA};
use crate::clases::masa::{InfoMasa, Orden, Resultado};
use crate::clases::{Completada, ContextoClase, InfoDispositivo};
use crate::descriptores::SolicitudControl;
use crate::error::{Causa, ConLugar, ErrorUsb, R};

/// El contexto que recibe un manejador: el controlador y su aparato.
pub struct CtxDisp<'a> {
    pub ctl: &'a mut Controlador,
    pub ranura: u8,
    pub info: InfoDispositivo,
    /// Posición del manejador en la ranura (`usize::MAX` si el contexto no es
    /// de un manejador).
    pub manejador: usize,
}

impl<'a> CtxDisp<'a> {
    pub fn nuevo(ctl: &'a mut Controlador, ranura: u8) -> CtxDisp<'a> {
        let info = ctl
            .ranuras
            .get(usize::from(ranura))
            .and_then(|d| d.as_ref())
            .map(|d| d.info.clone())
            .unwrap_or_default();
        CtxDisp { ctl, ranura, info, manejador: usize::MAX }
    }
}

impl ContextoClase for CtxDisp<'_> {
    fn aparato(&self) -> &InfoDispositivo {
        &self.info
    }

    fn control(&mut self, solicitud: SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>> {
        self.ctl.control(self.ranura, solicitud, salida, max_entrada)
    }

    fn armar_periodica(&mut self, endpoint: u8, largo: usize) -> R<()> {
        self.ctl.armar_periodica(self.ranura, endpoint, largo, 1)
    }

    fn armar_periodicas(&mut self, endpoint: u8, largo: usize, cuantas: usize) -> R<()> {
        self.ctl.armar_periodica(self.ranura, endpoint, largo, cuantas)
    }

    fn enviar(&mut self, endpoint: u8, datos: &[u8], id: u64) -> R<()> {
        self.ctl.enviar(self.ranura, endpoint, datos, id)
    }

    fn recibir(&mut self, endpoint: u8, largo: usize, id: u64) -> R<()> {
        self.ctl.recibir(self.ranura, endpoint, largo, id)
    }

    fn cancelar(&mut self, endpoint: u8) -> R<()> {
        self.ctl.cancelar(self.ranura, endpoint)
    }

    fn reiniciar_secuencia(&mut self, endpoint: u8) -> R<()> {
        self.ctl.reiniciar_secuencia(self.ranura, endpoint)
    }

    fn publicar(&mut self, evento: EventoUsb) {
        self.ctl.salida.push(evento);
    }

    fn anotar(&mut self, texto: String) {
        crate::nota!("{} ranura {}: {}", self.ctl.nombre, self.ranura, texto);
    }

    fn observar(&mut self, canal: &Canal) -> R<u64> {
        if self.manejador == usize::MAX {
            return Err(ErrorUsb::nuevo("observar un canal fuera de un manejador", Causa::NoSoportado));
        }
        let clave = crate::clases::clave_de_manejador(self.ctl.indice, self.ranura, self.manejador);
        self.ctl
            .puerto_servicio
            .observar(canal, clave, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)
            .en("PuertoObservar (canal de un manejador)")?;
        Ok(clave)
    }

    fn dejar_de_observar(&mut self, clave: u64) {
        let _ = self.ctl.puerto_servicio.cancelar_espera(clave);
    }
}

impl Controlador {
    /// La entrada del controlador en el árbol.
    pub fn entrada_controlador(&self) -> EntradaUsb {
        let mut e = EntradaUsb {
            id: self.id_controlador(),
            padre: usb::SIN_PADRE,
            controlador: self.indice as u8,
            tipo: tipo_entrada::CONTROLADOR,
            nivel: 0,
            fabricante: self.pci.0,
            producto: self.pci.1,
            bcd_usb: self.capacidades.version,
            puertos: self.puertos.len().min(255) as u8,
            estado: if self.muerto.is_none() { estado_entrada::EN_MARCHA } else { 0 }
                | if self.necesita_sondeo() { 0 } else { estado_entrada::CON_INTERRUPCION },
            ..EntradaUsb::default()
        };
        fijar_texto(&mut e.aparato, &self.nombre);
        fijar_texto(&mut e.cadena_producto, &self.capacidades.nombre);
        fijar_texto(&mut e.manejador, if self.necesita_sondeo() { "sondeo" } else { "interrupción" });
        e
    }

    /// La entrada de un aparato en el árbol.
    pub fn entrada_de(&self, d: &Dispositivo) -> EntradaUsb {
        let mut e = EntradaUsb {
            id: self.id_de(d.ranura),
            padre: match d.padre {
                Some(p) => self.id_de(p),
                None => self.id_controlador(),
            },
            controlador: self.indice as u8,
            tipo: if d.hub.is_some() { tipo_entrada::CONCENTRADOR } else { tipo_entrada::APARATO },
            velocidad: d.info.velocidad,
            nivel: d.nivel,
            ranura: d.ranura,
            puerto_raiz: d.puerto_raiz,
            puerto: d.puerto_padre,
            estado: if d.direccionado { estado_entrada::DIRECCIONADO } else { 0 }
                | if d.configurado { estado_entrada::CONFIGURADO } else { 0 }
                | if !d.manejadores.is_empty() || d.hub.is_some() || d.funciones.iter().any(|f| f.tomada()) { estado_entrada::ATENDIDO } else { 0 },
            ruta: d.ruta,
            fabricante: d.info.fabricante,
            producto: d.info.producto,
            bcd_usb: d.info.bcd_usb,
            bcd_dispositivo: d.info.bcd_dispositivo,
            clase: d.info.clase,
            subclase: d.info.subclase,
            protocolo: d.info.protocolo,
            puertos: d.hub.as_ref().map_or(0, |h| h.n_puertos),
            luces: d.manejadores.iter().filter_map(|m| m.objeto.as_ref()).fold(0, |l, o| l | o.luces_que_tiene()),
            ..EntradaUsb::default()
        };
        if let Some(c) = &d.config {
            let mut contadas = 0usize;
            for i in c.principales() {
                if contadas < e.resumen.len() {
                    e.resumen[contadas].clase = i.clase;
                    e.resumen[contadas].subclase = i.subclase;
                    e.resumen[contadas].protocolo = i.protocolo;
                    e.resumen[contadas].atendida = u8::from(
                        d.manejadores.iter().any(|m| m.interfaces.contains(&i.numero))
                            || d.funciones.iter().any(|f| f.tomada() && f.interfaces.contains(&i.numero)),
                    );
                }
                contadas += 1;
            }
            e.interfaces = contadas.min(255) as u8;
        }
        fijar_texto(&mut e.aparato, &self.nombre);
        fijar_texto(&mut e.cadena_producto, &d.info.cadena_producto);
        fijar_texto(&mut e.cadena_fabricante, &d.info.cadena_fabricante);
        let mut nombres: Vec<&str> = d.manejadores.iter().map(|m| m.nombre.as_str()).collect();
        if d.hub.is_some() {
            nombres.push("concentrador");
        }
        if d.funciones.iter().any(|f| f.tomada()) {
            nombres.push("otro servicio");
        }
        fijar_texto(&mut e.manejador, &nombres.join(" "));
        e
    }

    /// Un evento de conexión o desconexión de un aparato.
    pub fn evento_conexion(&self, d: &Dispositivo, conectado: bool) -> EventoUsb {
        EventoUsb {
            tipo: if conectado { tipo_evento::CONEXION } else { tipo_evento::DESCONEXION },
            dispositivo: self.id_de(d.ranura),
            instante_ns: Instante::ahora().como_ns().max(0) as u64,
            aparato: self.entrada_de(d),
            ..EventoUsb::default()
        }
    }

    /// Todo el árbol de este controlador: él mismo y sus aparatos, padres antes
    /// que hijos.
    pub fn arbol(&self) -> Vec<EntradaUsb> {
        let mut lista = Vec::new();
        lista.push(self.entrada_controlador());
        let mut pendientes: Vec<u8> = self
            .puertos
            .iter()
            .filter_map(|p| p.dispositivo)
            .collect();
        while let Some(ranura) = pendientes.first().copied() {
            pendientes.remove(0);
            if let Some(Some(d)) = self.ranuras.get(usize::from(ranura)) {
                lista.push(self.entrada_de(d));
                if let Some(h) = &d.hub {
                    pendientes.extend(h.hijos.iter().flatten().copied());
                }
            }
        }
        lista
    }

    // --- Reparto -----------------------------------------------------------------------

    /// Entrega una transferencia terminada a quien la armó.
    pub(super) fn entregar(&mut self, ranura: u8, c: Completada) {
        let Ok(d) = self.en_ranura(ranura) else { return };
        if d.hub.as_ref().is_some_and(|h| h.ep_direccion == c.endpoint) {
            self.hub_cambio(ranura, &c);
            return;
        }
        let Some(indice) = d.manejadores.iter().position(|m| m.endpoints.contains(&c.endpoint)) else { return };
        self.llamar_manejador(ranura, indice, |obj, ctx| obj.completada(ctx, c));
    }

    /// Llama a un manejador con el contexto de su aparato. El manejador sale
    /// de su lugar mientras corre y vuelve después (si el aparato sigue).
    pub fn llamar_manejador(
        &mut self,
        ranura: u8,
        indice: usize,
        f: impl FnOnce(&mut dyn crate::clases::Manejador, &mut CtxDisp<'_>),
    ) {
        let Some(mut objeto) = self
            .ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .and_then(|d| d.manejadores.get_mut(indice))
            .and_then(|m| m.objeto.take())
        else {
            return;
        };
        {
            let mut ctx = CtxDisp::nuevo(self, ranura);
            ctx.manejador = indice;
            f(&mut *objeto, &mut ctx);
        }
        if let Some(m) = self
            .ranuras
            .get_mut(usize::from(ranura))
            .and_then(|d| d.as_mut())
            .and_then(|d| d.manejadores.get_mut(indice))
        {
            m.objeto = Some(objeto);
        }
    }

    /// Lo que va por tiempo: los manejadores cuyo plazo venció y las lecturas
    /// permanentes que no se pudieron armar.
    pub(super) fn tics(&mut self) {
        let ahora = Instante::ahora();
        let mut vencidos: Vec<(u8, usize)> = Vec::new();
        let mut incompletas: Vec<(u8, u8)> = Vec::new();
        for d in self.ranuras.iter().flatten() {
            for (i, m) in d.manejadores.iter().enumerate() {
                if m.objeto.as_ref().and_then(|o| o.plazo()).is_some_and(|p| p <= ahora) {
                    vencidos.push((d.ranura, i));
                }
            }
            for (&punto, p) in &d.puntos {
                if p.errores < MAX_ERRORES_PERIODICA && p.periodica.as_ref().is_some_and(|q| q.armadas < q.cuantas) {
                    incompletas.push((d.ranura, punto));
                }
            }
        }
        for (r, punto) in incompletas {
            // Un punto detenido espera a que lo recuperen: tampoco ahora se puede.
            let _ = self.completar_periodica(r, punto);
        }
        for (r, i) in vencidos {
            self.llamar_manejador(r, i, |obj, ctx| obj.tic(ctx, ahora));
        }
        self.soltar_ajenos();
    }

    /// Quita los manejadores que dejan su aparato y publica sus interfaces.
    fn soltar_ajenos(&mut self) {
        let mut ajenos: Vec<(u8, usize, String)> = Vec::new();
        for d in self.ranuras.iter().flatten() {
            for (i, m) in d.manejadores.iter().enumerate() {
                if let Some(motivo) = m.objeto.as_ref().and_then(|o| o.suelta()) {
                    ajenos.push((d.ranura, i, motivo));
                }
            }
        }
        for (ranura, i, motivo) in ajenos {
            let Ok(d) = self.en_ranura_mut(ranura) else { continue };
            let Some(m) = d.manejadores.get_mut(i) else { continue };
            m.objeto = None;
            m.interfaces.clear();
            let endpoints = core::mem::take(&mut m.endpoints);
            // Los demás conservan su lugar, que va en la clave de lo que observan.
            while d.manejadores.last().is_some_and(|m| m.objeto.is_none() && m.interfaces.is_empty()) {
                d.manejadores.pop();
            }
            crate::nota!("{} ranura {}: se deja a un módulo: {}", self.nombre, ranura, motivo);
            if let Err(e) = self.abrir(ranura, &endpoints, &[]) {
                crate::error!("{} ranura {}: cerrar sus endpoints para dejarlo a un módulo: {}", self.nombre, ranura, e);
            }
            self.publicar_funciones(ranura);
        }
    }

    /// El controlador no tiene interrupciones: hay que revisarlo seguido.
    pub fn necesita_sondeo(&self) -> bool {
        self.anfitrion.sin_interrupciones()
    }

    /// El plazo más próximo de los manejadores de este controlador.
    pub fn proximo_plazo(&self) -> Option<Instante> {
        self.ranuras
            .iter()
            .flatten()
            .flat_map(|d| d.manejadores.iter())
            .filter_map(|m| m.objeto.as_ref().and_then(|o| o.plazo()))
            .min()
    }
}

    /// Los descriptores de un aparato suyo, la configuración puesta y su número de
    /// serie.
    pub fn descriptores_de(&self, aparato: u32) -> Option<(Vec<u8>, u8, String)> {
        let d = self.ranuras.iter().flatten().find(|d| self.id_de(d.ranura) == aparato)?;
        let mut bytes = d.crudo.clone();
        for c in &d.configuraciones {
            bytes.extend_from_slice(&c.crudo);
        }
        Some((bytes, d.config.as_ref().map_or(0, |c| c.valor), d.serie.clone().unwrap_or_default()))
    }

impl Controlador {
    /// Lo que cada manejador sabe de su aparato, con un encabezado por aparato.
    pub fn detalles(&self) -> String {
        let mut texto = String::new();
        for d in self.ranuras.iter().flatten() {
            for m in &d.manejadores {
                let Some(t) = m.objeto.as_ref().and_then(|o| o.detalle()) else { continue };
                texto.push_str(&format!("{} ranura {} {:04x}:{:04x}\n", self.nombre, d.ranura, d.info.fabricante, d.info.producto));
                texto.push_str(&t);
            }
        }
        texto
    }

    /// Fija las luces de los teclados (`aparato` 0, todos). Devuelve cuántos
    /// manejadores las tienen y el primer fallo.
    pub fn luces(&mut self, aparato: u32, luces: u8) -> (u32, Option<crate::error::ErrorUsb>) {
        let mut destinos = Vec::new();
        for d in self.ranuras.iter().flatten() {
            if aparato == 0 || d.info.id == aparato {
                destinos.extend((0..d.manejadores.len()).map(|i| (d.ranura, i)));
            }
        }
        let (mut cuantos, mut fallo) = (0u32, None);
        for (ranura, indice) in destinos {
            self.llamar_manejador(ranura, indice, |m, ctx| match m.luces(ctx, luces) {
                Some(Ok(())) => cuantos = cuantos.saturating_add(1),
                Some(Err(e)) => {
                    crate::error!("las luces de un teclado: {}", e);
                    fallo.get_or_insert(e);
                }
                None => {}
            });
        }
        (cuantos, fallo)
    }

    /// Los aparatos de almacenamiento masivo que hay: ranura, fabricante,
    /// producto y lo que se sabe de cada uno.
    pub fn almacenes(&mut self) -> Vec<(u8, u16, u16, InfoMasa)> {
        let mut lista = Vec::new();
        for ranura in 0..self.ranuras.len() {
            let Some(Some(d)) = self.ranuras.get_mut(ranura) else { continue };
            let (fabricante, producto) = (d.info.fabricante, d.info.producto);
            for m in d.manejadores.iter_mut() {
                if let Some(masa) = m.objeto.as_mut().and_then(|o| o.masa()) {
                    lista.push((ranura as u8, fabricante, producto, masa.info()));
                }
            }
        }
        lista
    }

    fn indice_masa(&mut self, ranura: u8) -> Option<usize> {
        let d = self.ranuras.get_mut(usize::from(ranura))?.as_mut()?;
        d.manejadores.iter_mut().position(|m| m.objeto.as_mut().is_some_and(|o| o.masa().is_some()))
    }

    /// Lo que se sabe del aparato de almacenamiento de la ranura.
    pub fn info_masa(&mut self, ranura: u8) -> Option<InfoMasa> {
        let i = self.indice_masa(ranura)?;
        let d = self.ranuras.get_mut(usize::from(ranura))?.as_mut()?;
        d.manejadores.get_mut(i)?.objeto.as_mut()?.masa().map(|m| m.info())
    }

    /// Pide una orden al aparato de almacenamiento de la ranura.
    pub fn pedir_masa(&mut self, ranura: u8, orden: Orden) -> Result<u64, String> {
        let Some(i) = self.indice_masa(ranura) else {
            return Err(String::from("el aparato no es de almacenamiento masivo o ya no está"));
        };
        let mut r = Err(String::from("el aparato ya no está"));
        self.llamar_manejador(ranura, i, |obj, ctx| {
            if let Some(m) = obj.masa() {
                r = m.pedir(ctx, orden);
            }
        });
        r
    }

    /// `true` si el aparato de almacenamiento de la ranura tiene una orden sin
    /// terminar; uno que se fue (aunque otro ocupe su ranura) no la tiene.
    pub fn masa_ocupada(&mut self, ranura: u8) -> bool {
        let Some(i) = self.indice_masa(ranura) else { return false };
        let Some(Some(d)) = self.ranuras.get_mut(usize::from(ranura)) else { return false };
        d.manejadores.get_mut(i).and_then(|m| m.objeto.as_mut()).and_then(|o| o.masa()).is_some_and(|m| m.ocupada())
    }

    /// El resultado de la orden pedida, si ya terminó.
    pub fn resultado_masa(&mut self, ranura: u8) -> Option<Resultado> {
        let i = self.indice_masa(ranura)?;
        let d = self.ranuras.get_mut(usize::from(ranura))?.as_mut()?;
        d.manejadores.get_mut(i)?.objeto.as_mut()?.masa()?.tomar_resultado()
    }
}
