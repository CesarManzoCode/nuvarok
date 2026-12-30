//! Las barras en el escritorio: les da lo que leen de los servicios (pedido sin
//! esperar y solo si algún módulo lo usa), las pone como capas, les pasa el
//! ratón y hace lo que piden.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use biblioteca as nv;
use entorno::codec::Escritor;
use entorno::configuracion::orden;
use entorno::llamar::{Fallo, Pendiente};
use entorno::servidor::Servidor;

use crate::atajos::{Accion, accion};
use crate::barras::datos::{Obrero, fuente};
use crate::barras::modulos::{Contexto, Datos, Estado, Mundo, Tipo, Ventanita, Wifi};
use crate::barras::{self, Cambio, Efecto, Lienzos, Raton};
use crate::capas::{Capa, Capas, Nivel};
use crate::dano::DanosDelPlano;
use crate::gestor::Contenido;
use crate::indicador_bluetooth::Indicador as IndicadorBluetooth;
use crate::indicador_wifi::Novedad;

use super::ordenes::Dueno;
use super::{CLAVE_ANCLA, CLAVE_BLUETOOTH, CLAVE_DATOS, CLAVE_ESTADO, CLAVE_MODEM, CLAVE_WIFI, CADA_ESTADO_NS, Escritorio, SucesoDeCapa, ahora, despertar_con};

/// Alto de los iconos dibujados, en puntos.
const LADO_ICONO: u32 = 26;
const CADA_DISCO_NS: u64 = 30_000_000_000;
const CUADRO_NS: u64 = 16_000_000;

#[derive(Default)]
pub(super) struct Barras {
    pub(super) b: barras::Barras,
    pub(super) datos: Datos,
    fuentes: u32,
    obrero: Option<Obrero>,
    /// Lo del gestor y la hora con que están puestas.
    huella: u64,
    /// Algún reloj muestra los segundos.
    con_segundos: bool,
    /// La última pasada movió algo.
    movio: bool,
    reservas: Vec<[i32; 4]>,
    proximo_disco: u64,
    probado_bluetooth: bool,
    /// Lo que falta por escribir en la configuración y lo que se espera.
    por_fijar: Vec<(&'static str, String)>,
    fijando: Option<Pendiente>,
}

fn mezclar(h: u64, b: &[u8]) -> u64 {
    b.iter().fold(h ^ 0xff, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3))
}

/// Cambia la imagen de una capa y ensucia solo donde difiere de la que tenía.
pub(super) fn cambiar_imagen(capas: &mut Capas, danos: &mut DanosDelPlano, id: u64, nueva: Contenido) {
    let mut zonas = Vec::new();
    capas.repintar(id, danos, |en: &mut Contenido| {
        zonas = barras::diferencias(en, &nueva);
        en.cambiar_por(nueva);
        zonas.pop().unwrap_or_default()
    });
    for z in zonas {
        capas.repintar(id, danos, |_: &mut Contenido| z);
    }
}

impl Escritorio {
    /// La configuración o las pantallas cambiaron.
    pub(super) fn configurar_barras(&mut self) {
        let pantallas = self.gestor.vistas().max(1);
        self.barras.b.configurar(&self.ajustes, pantallas);
        let fuentes = self.barras.b.fuentes(&self.ajustes);
        // Lo que nadie pide se olvida.
        if fuentes & fuente::ESTADO == 0 {
            self.barras.datos.estado = None;
        }
        if fuentes & fuente::WIFI == 0 {
            self.wifi = Default::default();
            self.barras.datos.wifi = Wifi::default();
        }
        if fuentes & fuente::MODEM == 0 {
            self.modem = Default::default();
            self.barras.datos.movil = None;
        }
        if fuentes & fuente::BLUETOOTH == 0 {
            self.bluetooth = IndicadorBluetooth::default();
            self.barras.datos.bluetooth = None;
            self.barras.probado_bluetooth = false;
        }
        (self.proximo_estado, self.proximo_ancla, self.barras.proximo_disco) = (0, 0, 0);
        self.barras.fuentes = fuentes;
        self.barras.con_segundos = self.barras.b.modulos.iter().any(|m| {
            m.tipo == Tipo::Reloj && self.ajustes.objeto("modulo", &m.nombre, "").texto("formato").is_some_and(|f| f.contains("{segundo"))
        });
        let nombres: Vec<String> = self.barras.b.modulos.iter().map(|m| m.nombre.clone()).collect();
        self.cancelar_ordenes_de_modulos(&nombres);
    }

    /// Una vez por vuelta.
    pub(super) fn barras_al_dia(&mut self, s: &mut Servidor, momento: u64) {
        self.fijar_pendientes();
        if self.barras.b.hay() {
            self.leer_de_servicios(s, momento);
            self.correr_propios(s, momento);
            self.barras.b.vencer(momento);
        }
        for id in core::mem::take(&mut self.barras.b.sobran) {
            self.capas.quitar(id, &mut self.danos, momento);
        }
        let huella = self.huella_del_mundo();
        if huella != self.barras.huella || self.barras.b.sucio {
            self.barras.huella = huella;
            self.componer_barras(momento);
        }
        // Con un cuadro en camino, lo que se pintara no se vería.
        if self.pantalla.mostrando() || self.pantalla.apagada() {
            return;
        }
        let cambios = self.barras.b.animar(momento / 1_000_000);
        self.barras.movio = !cambios.is_empty();
        for (id, zona) in cambios {
            self.repintar_barra(id, zona);
        }
    }

    pub(super) fn barras_en_marcha(&self) -> bool {
        self.barras.movio && self.barras.b.en_marcha()
    }

    /// Lo que sigue en marcha sin que el último cuadro cambiara vuelve al siguiente.
    pub(super) fn plazo_de_barras(&self) -> Option<u64> {
        let espera = !self.pantalla.mostrando() && !self.pantalla.apagada() && self.barras.b.en_marcha();
        espera.then(|| ahora() + CUADRO_NS)
    }

    fn leer_de_servicios(&mut self, s: &mut Servidor, momento: u64) {
        let fuentes = self.barras.fuentes;
        if fuentes & fuente::ESTADO != 0 {
            self.pedir_estado(s, momento);
        }
        if fuentes & fuente::ANCLA != 0 {
            self.mirar_ancla(s, momento);
        }
        if fuentes & fuente::WIFI != 0 {
            self.mirar_wifi(s, momento);
        }
        if fuentes & fuente::MODEM != 0 {
            self.mirar_modem(s, momento);
        }
        if fuentes & fuente::BLUETOOTH != 0 {
            self.mirar_bluetooth(s);
        }
        self.mirar_obrero(s);
        if momento >= self.barras.proximo_disco && self.barras.b.modulos.iter().any(|m| m.tipo == Tipo::Disco) {
            self.barras.proximo_disco = momento + CADA_DISCO_NS;
            self.pedir_orden(s, Dueno::Modulo(String::new()), "espacio", false);
        }
    }

    fn mirar_obrero(&mut self, s: &mut Servidor) {
        let quiere = self.barras.fuentes & fuente::DEL_HILO;
        // Una fuente nueva pide otra conexión: el hilo se hace de nuevo.
        let sirve = self.barras.obrero.as_ref().is_some_and(|o| quiere & !o.quiere() == 0);
        if sirve {
            if let Some(o) = &mut self.barras.obrero {
                o.querer(quiere);
            }
        } else if quiere != 0 {
            let _ = s.puerto.cancelar_espera(CLAVE_DATOS);
            self.barras.obrero = Obrero::lanzar(&self.sesion, quiere);
            if let Some(o) = &self.barras.obrero {
                despertar_con(s, &o.canal, CLAVE_DATOS);
            }
        }
        let Some(o) = &self.barras.obrero else { return };
        let Some(leido) = o.recoger() else { return };
        despertar_con(s, &o.canal, CLAVE_DATOS);
        let red = leido.red.iter().find(|i| i.enlace).map_or((0, 0), |i| (i.bajada, i.subida));
        let temperatura = leido.equipo.temperaturas.iter().map(|t| t.1).max().unwrap_or(0);
        let bateria = leido.equipo.bateria.as_ref().map_or(0, |b| b.porcentaje);
        self.barras.datos.hilo = leido;
        self.anotar_graficas(&[("temperatura", (temperatura / 100) as i32), ("bateria", bateria as i32 * 10)]);
        // La red se escala al mayor de lo guardado.
        self.anotar_graficas(&[("bajada", (red.0 / 1024).min(1 << 30) as i32), ("subida", (red.1 / 1024).min(1 << 30) as i32)]);
        self.barras.b.sucio = true;
    }

    fn anotar_graficas(&mut self, valores: &[(&str, i32)]) {
        for m in self.barras.b.modulos.iter_mut().filter(|m| m.tipo == Tipo::Grafica) {
            let o = self.ajustes.objeto("modulo", &m.nombre, "");
            let dato = o.texto("dato").unwrap_or("procesador");
            let Some(v) = valores.iter().find(|v| v.0 == dato) else { continue };
            let puntos = o.entero("puntos", 60).clamp(8, 240) as usize;
            m.historia.push(v.1);
            let sobran = m.historia.len().saturating_sub(puntos);
            m.historia.drain(..sobran);
        }
    }

    fn pedir_estado(&mut self, s: &mut Servidor, momento: u64) {
        let hecho = if let Some(p) = self.estado_pedido {
            let Some(hecho) = self.sesion.sistema.mirar_estado(&p) else { return };
            self.estado_pedido = None;
            hecho
        } else {
            if momento < self.proximo_estado {
                return;
            }
            self.proximo_estado = momento + CADA_ESTADO_NS;
            match self.sesion.sistema.pedir_estado() {
                Ok(p) => {
                    self.estado_pedido = Some(p);
                    despertar_con(s, self.sesion.sistema.0.canal(), CLAVE_ESTADO);
                    return;
                }
                Err(f) => Err(f),
            }
        };
        match hecho {
            Ok(e) => {
                let antes = self.barras.datos.estado.as_ref().map_or([0; 3], |x| x.carga);
                // Procesadores ocupados, en centésimas.
                let ocupados = (u64::from(e.uso_milesimas.min(1000)) * u64::from(e.cpus) / 10).min(1 << 20) as i64;
                // Medias móviles de 1, 5 y 15 minutos con una muestra cada 2 s.
                let carga = [30, 150, 450].map(|n| {
                    let i = [30, 150, 450].iter().position(|x| *x == n).unwrap_or(0);
                    let v = i64::from(antes[i]);
                    let paso = (ocupados - v) / n;
                    (v + if paso == 0 { (ocupados - v).signum() } else { paso }) as u32
                });
                let usada = e.memoria_total.saturating_sub(e.memoria_libre);
                let memoria = (u128::from(usada) * 1000 / u128::from(e.memoria_total.max(1))) as i32;
                let uso = (e.uso_milesimas / 10).min(100);
                self.barras.datos.estado = Some(Estado {
                    persona: e.persona,
                    maquina: e.maquina,
                    encendido_s: e.encendido_ns / 1_000_000_000,
                    memoria_total: e.memoria_total,
                    memoria_libre: e.memoria_libre,
                    cpus: e.cpus,
                    procesos: e.procesos,
                    hilos: e.hilos,
                    uso,
                    carga,
                });
                self.anotar_graficas(&[("procesador", uso as i32 * 10), ("memoria", memoria)]);
                self.barras.b.sucio = true;
            }
            Err(f) => {
                nv::eprintln!("escritorio: ESTADO: {}", f);
                self.barras.datos.estado = None;
                self.proximo_estado = u64::MAX;
                self.barras.b.sucio = true;
            }
        }
    }

    /// Si la sesión tiene el super sudo levantado. Se pregunta sin esperar: el
    /// escritorio no se para por `ancla`.
    fn mirar_ancla(&mut self, s: &mut Servidor, momento: u64) {
        if let Some(p) = self.ancla_pedida {
            let Some(hecho) = self.sesion.ancla.mirar_estado(&p) else { return };
            self.ancla_pedida = None;
            match hecho {
                Ok(e) => self.poner_levantado(e.levantadas != 0),
                Err(f) => self.sin_ancla(f),
            }
            return;
        }
        if momento < self.proximo_ancla {
            return;
        }
        self.proximo_ancla = momento + CADA_ESTADO_NS;
        let avisar = match self.avisar_ancla {
            // Sin los cambios, lo leído puede haber quedado viejo.
            Some(a) if self.cambios.is_some() => Ok(a),
            _ => self.sesion.configuracion.si("ancla.aviso"),
        };
        match avisar {
            Ok(false) => self.poner_levantado(false),
            Ok(true) => match self.sesion.ancla.pedir_estado() {
                Ok(p) => {
                    self.ancla_pedida = Some(p);
                    despertar_con(s, self.sesion.ancla.0.canal(), CLAVE_ANCLA);
                }
                Err(f) => self.sin_ancla(f),
            },
            Err(f) => self.sin_ancla(f),
        }
    }

    fn poner_levantado(&mut self, v: bool) {
        if v != self.barras.datos.levantado {
            self.barras.datos.levantado = v;
            self.barras.b.sucio = true;
        }
    }

    fn sin_ancla(&mut self, f: Fallo) {
        nv::eprintln!("escritorio: no se sabrá si el super sudo está levantado: {}", f);
        self.proximo_ancla = u64::MAX;
        self.poner_levantado(false);
    }

    fn mirar_wifi(&mut self, s: &mut Servidor, momento: u64) {
        match self.wifi.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.wifi.canal() {
                    despertar_con(s, c, CLAVE_WIFI);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Wi-Fi", &texto),
        }
        let (senal, (ssid, calidad)) = (self.wifi.senal(), self.wifi.red());
        let w = &mut self.barras.datos.wifi;
        if (w.senal, &w.ssid, w.calidad) != (senal, &ssid, calidad) {
            (w.senal, w.ssid, w.calidad) = (senal, ssid, calidad);
            self.barras.b.sucio = true;
        }
    }

    fn mirar_modem(&mut self, s: &mut Servidor, momento: u64) {
        match self.modem.mirar(&self.sesion, momento) {
            Novedad::Nada => {}
            Novedad::Esperar => {
                if let Some(c) = self.modem.canal() {
                    despertar_con(s, c, CLAVE_MODEM);
                }
            }
            Novedad::Avisar(texto) => self.aviso("Datos móviles", &texto),
        }
        let barras = self.modem.barras();
        let igual = match (self.modem.texto(), &self.barras.datos.movil) {
            (Some(t), Some((a, b))) => t == a.as_str() && barras == *b,
            (t, a) => t.is_none() && a.is_none(),
        };
        if !igual {
            self.barras.datos.movil = self.modem.texto().map(|t| (String::from(t), barras));
            self.barras.b.sucio = true;
        }
    }

    fn mirar_bluetooth(&mut self, s: &mut Servidor) {
        let mut cambio = false;
        if !self.barras.probado_bluetooth {
            self.barras.probado_bluetooth = true;
            self.bluetooth = IndicadorBluetooth::nuevo(&self.sesion.sistema);
            if let Some(c) = self.bluetooth.canal()
                && let Err(f) = s.observar(c, CLAVE_BLUETOOTH, nv::interfaz::senales::LEGIBLE | nv::interfaz::senales::PAR_CERRADO)
            {
                self.aviso("Bluetooth", &format!("la barra no seguirá sus cambios: {}", f.nombre()));
            }
            cambio = true;
        }
        let (hay, perdido) = self.bluetooth.atender();
        if perdido {
            let _ = s.puerto.cancelar_espera(CLAVE_BLUETOOTH);
        }
        if hay || cambio {
            self.barras.datos.bluetooth = self.bluetooth.texto().map(|t| (t, self.bluetooth.conectados()));
            self.barras.b.sucio = true;
        }
    }

    /// Los módulos propios a los que les toca correr.
    fn correr_propios(&mut self, s: &mut Servidor, momento: u64) {
        for i in 0..self.barras.b.modulos.len() {
            let m = &mut self.barras.b.modulos[i];
            if m.tipo != Tipo::Propio || m.propio.corriendo || momento < m.propio.proximo_ns {
                continue;
            }
            let nombre = m.nombre.clone();
            let o = self.ajustes.objeto("modulo", &nombre, "");
            let Some(orden_) = o.texto("orden").filter(|t| !t.is_empty()) else {
                m.propio.proximo_ns = u64::MAX;
                continue;
            };
            let ejecucion = String::from(o.texto("ejecucion").unwrap_or("intervalo"));
            let cada = o.entero("intervalo", 0).clamp(0, 86_400) as u64;
            m.propio.proximo_ns = if cada == 0 || ejecucion == "senal" { u64::MAX } else { momento + cada * 1_000_000_000 };
            m.propio.corriendo = true;
            let orden_ = String::from(orden_);
            self.pedir_orden(s, Dueno::Modulo(nombre), &orden_, ejecucion == "continua");
        }
    }

    /// Un renglón, o la salida entera, de la orden de un módulo.
    pub(super) fn orden_contestada_en_modulo(&mut self, nombre: &str, texto: &str, terminada: bool) {
        if nombre.is_empty() {
            self.anotar_discos(texto);
            return;
        }
        let Some(m) = self.barras.b.modulos.iter_mut().find(|m| m.nombre == nombre) else { return };
        if terminada {
            m.propio.corriendo = false;
        }
        let o = self.ajustes.objeto("modulo", nombre, "");
        let continua = o.texto("ejecucion") == Some("continua");
        // La continua ya dio sus renglones: al terminar no queda nada que poner.
        if continua && terminada && texto.is_empty() {
            return;
        }
        let json = o.texto("salida") == Some("json");
        barras::formato::leer_salida(&mut m.propio, texto, json);
        self.barras.b.sucio = true;
    }

    fn anotar_discos(&mut self, salida: &str) {
        let bytes = |n: &str, unidad: &str| -> Option<u64> {
            let (entero, decima) = n.split_once('.').unwrap_or((n, "0"));
            let potencia = match unidad {
                "B" => 0,
                "KiB" => 1,
                "MiB" => 2,
                "GiB" => 3,
                "TiB" => 4,
                _ => return None,
            };
            let v = entero.parse::<u64>().ok()?.checked_mul(10)?.checked_add(decima.parse::<u64>().ok()?)?;
            v.checked_mul(1 << (10 * potencia)).map(|v| v / 10)
        };
        self.barras.datos.discos = salida
            .lines()
            .filter_map(|r| {
                let c: Vec<&str> = r.split_whitespace().collect();
                match c[..] {
                    [punto, _, total, u1, libre, u2] => Some((String::from(punto), bytes(total, u1)?, bytes(libre, u2)?)),
                    _ => None,
                }
            })
            .take(32)
            .collect();
        self.barras.b.sucio = true;
    }

    fn huella_del_mundo(&self) -> u64 {
        if !self.barras.b.hay() {
            return 0;
        }
        let mut h = mezclar(0xcbf2_9ce4_8422_2325, &[self.gestor.actual as u8]);
        let foco = self.gestor.foco();
        let ids = self.enlaces.iter().map(|e| e.ventana).chain(self.consolas.iter().filter_map(|c| c.1.ventana));
        for v in ids.filter_map(|id| self.gestor.ventana(id)) {
            h = mezclar(h, &v.id.to_le_bytes());
            h = mezclar(h, v.titulo.as_bytes());
            h = mezclar(h, &[v.espacio as u8, u8::from(v.minimizada), u8::from(foco == Some(v.id))]);
        }
        for i in 0..self.gestor.vistas() {
            let r = self.gestor.pantalla_de(i);
            for n in [r.x, r.y, r.ancho, r.alto] {
                h = mezclar(h, &n.to_le_bytes());
            }
        }
        h = mezclar(h, self.teclado.activa().as_bytes());
        h = mezclar(h, &[u8::from(self.teclado.bloqueo_mayusculas()), u8::from(self.teclado.bloqueo_numerico())]);
        h = mezclar(h, &self.avisos.lista.len().to_le_bytes());
        // El reloj cambia al minuto, salvo que alguno muestre los segundos.
        let s = nv::tiempo::pared() / 1_000_000_000;
        mezclar(h, &(if self.barras.con_segundos { s } else { s / 60 }).to_le_bytes())
    }

    fn mundo(&self) -> Mundo {
        let foco = self.gestor.foco();
        let ids = self.enlaces.iter().map(|e| e.ventana).chain(self.consolas.iter().filter_map(|c| c.1.ventana));
        let mut ventanas: Vec<Ventanita> = ids
            .filter_map(|id| self.gestor.ventana(id))
            .map(|v| Ventanita {
                id: v.id,
                titulo: v.titulo.clone(),
                espacio: v.espacio,
                activa: foco == Some(v.id),
                minimizada: v.minimizada,
            })
            .collect();
        ventanas.sort_by_key(|v| v.id);
        ventanas.dedup_by_key(|v| v.id);
        let pared = nv::tiempo::pared();
        Mundo {
            actual: self.gestor.actual,
            ventanas,
            teclado: String::from(self.teclado.activa()),
            mayusculas: self.teclado.bloqueo_mayusculas(),
            numerico: self.teclado.bloqueo_numerico(),
            avisos: self.avisos.lista.len(),
            segundos: if pared > 0 { pared / 1_000_000_000 } else { 0 },
            zona: self.estilo.zona,
        }
    }

    fn componer_barras(&mut self, momento: u64) {
        self.barras.b.sucio = false;
        let mundo = self.mundo();
        let c = Contexto { ajustes: &self.ajustes, datos: &self.barras.datos, mundo: &mundo, lado: LADO_ICONO };
        let mut l = Lienzos { recursos: &mut self.recursos, escala: self.estilo.escala_c, ahora: momento };
        for i in 0..self.barras.b.barras.len() {
            let pantalla = self.gestor.pantalla_de(self.barras.b.barras[i].pantalla);
            let cambio = self.barras.b.componer(i, &c, pantalla, &mut l);
            let b = &self.barras.b.barras[i];
            match cambio {
                Cambio::Nada => {}
                Cambio::Poner(contenido) => {
                    let o = c.ajustes.objeto("barra", &b.nombre, "");
                    let capa = Capa {
                        id: b.id,
                        nombre: format!("barra.{}", b.nombre),
                        vista: b.pantalla,
                        nivel: b.nivel,
                        rect: b.rect,
                        contenido,
                        opacidad: 255,
                        // Sin escribir, la barra se difumina con lo demás (`desenfoque.poner`).
                        desenfoque: o.texto("desenfoque").is_none_or(|v| !matches!(v.split_whitespace().next(), Some("0" | "no"))),
                        entrada: b.entrada,
                    };
                    self.capas.poner(capa, &mut self.danos, momento);
                }
                Cambio::Repintar(contenido) => cambiar_imagen(&mut self.capas, &mut self.danos, b.id, contenido),
                Cambio::Quitar => self.capas.quitar(b.id, &mut self.danos, momento),
            }
        }
        let vistas = &self.gestor;
        if let Some((cambio, pantalla)) = self.barras.b.componer_tarjeta(&c, |v| vistas.pantalla_de(v), &mut l)
            && let Some(t) = &self.barras.b.tarjeta
        {
            match cambio {
                Cambio::Poner(contenido) => {
                    let capa = Capa {
                        id: t.id,
                        nombre: String::from("barra.emergente"),
                        vista: pantalla,
                        nivel: Nivel::Encima,
                        rect: t.rect,
                        contenido,
                        opacidad: 255,
                        desenfoque: false,
                        entrada: true,
                    };
                    self.capas.poner(capa, &mut self.danos, momento);
                }
                Cambio::Repintar(contenido) => cambiar_imagen(&mut self.capas, &mut self.danos, t.id, contenido),
                Cambio::Nada | Cambio::Quitar => {}
            }
        }
        // La tarjeta pudo no tener nada que mostrar.
        for id in core::mem::take(&mut self.barras.b.sobran) {
            self.capas.quitar(id, &mut self.danos, momento);
        }
        let reservas: Vec<[i32; 4]> = (0..self.gestor.vistas()).map(|v| self.barras.b.reservas(v)).collect();
        if reservas != self.barras.reservas {
            for (v, r) in reservas.iter().enumerate() {
                self.gestor.reservar(v, *r);
            }
            self.barras.reservas = reservas;
            self.danos.todo();
        }
    }

    fn repintar_barra(&mut self, id: u64, zona: dibujo::Rect) {
        let (barras_, recursos) = (&mut self.barras.b, &mut self.recursos);
        self.capas.repintar(id, &mut self.danos, |en: &mut Contenido| barras_.pintar(id, en, recursos, &[zona]));
    }

    pub(super) fn raton_en_barra(&mut self, s: &mut Servidor, id: u64, x: i32, y: i32, suceso: SucesoDeCapa) {
        let suceso = match suceso {
            SucesoDeCapa::Mover => Raton::Mover,
            SucesoDeCapa::Apretar(b) => Raton::Apretar(b),
            SucesoDeCapa::Soltar(b) => Raton::Soltar(b),
            SucesoDeCapa::Rueda(n) => Raton::Rueda(n),
            SucesoDeCapa::Salir => Raton::Salir,
        };
        let momento = ahora();
        let mundo = self.mundo();
        let c = Contexto { ajustes: &self.ajustes, datos: &self.barras.datos, mundo: &mundo, lado: LADO_ICONO };
        let efectos = self.barras.b.raton(id, x, y, suceso, &c, momento);
        self.hacer_de_barra(s, efectos);
    }

    /// `barra …` y `modulo …`.
    pub(super) fn accion_de_barra(&mut self, s: &mut Servidor, args: &[String]) {
        let mundo = self.mundo();
        let c = Contexto { ajustes: &self.ajustes, datos: &self.barras.datos, mundo: &mundo, lado: LADO_ICONO };
        match self.barras.b.accion(args, &c) {
            Ok((efectos, de_nuevo)) => {
                if de_nuevo {
                    self.configurar_barras();
                }
                self.hacer_de_barra(s, efectos);
            }
            Err(t) => self.aviso("Barra", &t),
        }
    }

    fn hacer_de_barra(&mut self, s: &mut Servidor, efectos: Vec<Efecto>) {
        let momento = ahora();
        for e in efectos {
            match e {
                Efecto::Accion(a) => self.ejecutar(s, a),
                Efecto::Texto(t) if t == "nada" => {}
                Efecto::Texto(t) => match accion(&t) {
                    Ok(a) => self.ejecutar(s, a),
                    Err(f) => self.aviso("Barra", &f),
                },
                Efecto::Fijar(clave, valor) => {
                    // De varios seguidos solo importa el último.
                    self.barras.por_fijar.retain(|p| p.0 != clave);
                    self.barras.por_fijar.push((clave, valor));
                    self.fijar_pendientes();
                }
                Efecto::Equipo(o) => {
                    if let Some(h) = &self.barras.obrero {
                        h.ordenar(o);
                    }
                }
                Efecto::Abrir(n) => self.ejecutar(s, Accion::Abrir(String::from(n))),
                Efecto::Ventana(id) => {
                    let Some((espacio, minimizada)) = self.gestor.ventana(id).map(|v| (v.espacio, v.minimizada)) else { continue };
                    if minimizada {
                        self.gestor.restaurar(id, momento);
                    } else {
                        if espacio != self.gestor.actual {
                            self.gestor.ir_a(espacio, momento);
                        }
                        self.gestor.enfocar(id, momento);
                    }
                    self.danos.todo();
                }
                Efecto::Cerrar(id) => self.pedir_cerrar(id),
                Efecto::Llevar(id, n) => {
                    self.gestor.llevar(id, n, momento);
                    self.danos.todo();
                }
            }
        }
    }

    /// Escribe en la configuración sin esperar la respuesta.
    fn fijar_pendientes(&mut self) {
        let c = &self.sesion.configuracion.0;
        if let Some(p) = self.barras.fijando {
            let Some(hecho) = c.mirar(&p) else { return };
            self.barras.fijando = None;
            if let Err(f) = hecho {
                nv::eprintln!("escritorio: no se pudo fijar: {}", f);
            }
        }
        if self.barras.por_fijar.is_empty() {
            return;
        }
        let (clave, valor) = self.barras.por_fijar.remove(0);
        match self.sesion.configuracion.0.enviar(orden::FIJAR, Escritor::default().texto(clave).texto(&valor)) {
            Ok(p) => self.barras.fijando = Some(p),
            Err(f) => self.aviso("Configuración", &format!("{}: {}", clave, f)),
        }
    }
}
