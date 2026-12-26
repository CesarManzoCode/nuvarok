//! El administrador de conexiones por software: busca lo que hay, le hace sus
//! túneles y atiende lo que se conecta y se quita.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::familias::thunderbolt::{DialectoFirmware, Dormida, NovedadesNhi};
use controlador::familias::{Comun, Reanudacion};
use controlador::{Causa, Fallo, espera};

use crate::control::Suceso;
use crate::dominio::{Dominio, Tarea};
use crate::registros::tipo;
use crate::tmu::ModoTmu;
use crate::topologia::{Ad, Modelo, ancho, puerto_en};
use crate::tuneles::Clase;

/// Lo que se atiende de una vez, para que un aparato que no para de avisar no
/// deje sin turno a los demás.
const POR_TURNO: usize = 64;
/// Menos que esto deja a USB 3 casi sin lugar.
const USB3_POCO: i32 = 1500;

impl Dominio {
    /// Pone en marcha el dominio: elige quién administra las conexiones, busca lo
    /// que ya está conectado y le hace sus túneles.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        // Si el firmware del equipo cedió el control, es del sistema aunque el
        // chip tenga su propio administrador.
        if !self.permitidos.nativo && self.info.firmware != DialectoFirmware::Ninguno && self.icm_disponible() {
            return self.arrancar_firmware();
        }
        self.arrancar_software()
    }

    fn arrancar_software(&mut self) -> Result<(), Fallo> {
        let raiz = self.leer_enrutador(0, None).map_err(|f| f.en("al leer el enrutador del equipo"))?;
        self.topo.raiz = Some(raiz);
        self.configurar_enrutador(raiz)?;
        self.completar_enrutador(raiz)?;
        if self.pedir_tmu(raiz, ModoTmu::Bajo).is_ok() {
            let r = self.encender_tmu(raiz);
            self.seguir("al encender el reloj del enrutador del equipo", r);
        }
        let x = self.topo.enr(raiz)?;
        let (usb4, version) = (x.es_usb4(), x.usb4);
        let mut empezar_de_cero = usb4 && (self.info.reiniciado || (self.opciones.reiniciar && version == 1));
        if empezar_de_cero && !self.info.reiniciado {
            // Lo conectado se vuelve a anunciar solo.
            if let Err(f) = self.reiniciar_raiz(raiz) {
                self.avisar(format!("no se pudo empezar de cero y se conserva lo que hizo el firmware del equipo: {}", f));
                empezar_de_cero = false;
            }
        }
        if !empezar_de_cero {
            self.mirar_enrutador(raiz);
            self.adoptar_tuneles();
        }
        self.usb3_de_todos(raiz);
        self.agregar_dp(raiz);
        self.andando = true;
        for e in self.topo.rama(raiz) {
            self.decidir(e);
        }
        self.tunelizar_dp();
        Ok(())
    }

    /// Se queda con los túneles que hizo el firmware del equipo.
    fn adoptar_tuneles(&mut self) {
        for t in self.descubrir_tuneles(true) {
            let (clase, origen, destino) = (t.clase, t.origen, t.destino);
            let que = self.describir_tunel(&t);
            self.guardar_tunel(t);
            self.anotar(format!("ya estaba el túnel {}", que));
            match clase {
                Clase::Pcie => {
                    let mut e = destino.e;
                    while e != origen.e {
                        if let Ok(x) = self.topo.enr_mut(e) {
                            x.de_arranque = true;
                        }
                        match self.topo.padre(e) {
                            Some(p) => e = p,
                            None => break,
                        }
                    }
                }
                Clase::Dp => {
                    self.descubrir_grupo(origen, destino);
                    if !self.recursos_dp.contains(&destino) {
                        self.recursos_dp.push(destino);
                    }
                }
                _ => {}
            }
        }
    }

    // --- Atender ---

    /// Llegó un aviso del controlador del NHI. Devuelve lo que trajo: los datos
    /// entre equipos los mueve quien lleva la red.
    pub fn atender(&mut self, numero: u32, paquete: &Paquete) -> NovedadesNhi {
        self.control.nhi().atender(numero, paquete)
    }

    /// Hace lo que esté pendiente. Se llama después de `atender` y cuando venza
    /// `proximo`.
    pub fn avanzar(&mut self) {
        if self.dormido {
            return;
        }
        for _ in 0..POR_TURNO {
            let Some(s) = self.control.suceso() else { break };
            self.suceso(s);
        }
        for _ in 0..POR_TURNO {
            let Some(t) = self.tarea_vencida() else { break };
            self.hacer_tarea(t);
        }
        self.avanzar_equipos();
        if self.control.hay_sucesos() {
            // Quedó algo: que se vuelva a llamar enseguida.
            self.en_ms(0, Tarea::Seguir);
        }
    }

    /// Cuándo hay que volver a llamar a `avanzar` aunque no llegue nada, de
    /// `monotonico`.
    pub fn proximo(&self) -> Option<i64> {
        if self.dormido {
            return None;
        }
        let tarea = self.tareas.iter().map(|(cuando, _)| *cuando).min();
        [tarea, self.proximo_equipos()].into_iter().flatten().min()
    }

    fn suceso(&mut self, s: Suceso) {
        match s {
            // Con administrador de firmware, él atiende las conexiones.
            Suceso::Conexion { .. } | Suceso::AnchoDp { .. } if self.firmware.is_some() || !self.andando => {}
            Suceso::Conexion { ruta, puerto, quitado } => self.conexion(ruta, puerto, quitado),
            Suceso::AnchoDp { ruta, puerto } => match self.topo.por_ruta(ruta) {
                Some(e) => self.pedido_ancho_nuevo(Ad { e, p: puerto }),
                None => self.anotar(format!("pide ancho DisplayPort un enrutador que no está, en {:x}", ruta)),
            },
            Suceso::Aviso { ruta, puerto, codigo } => {
                self.anotar(format!("aviso de {:x}:{}: {}", ruta, puerto, crate::control::error::nombre(codigo)));
            }
            Suceso::Equipo(p) => self.paquete_de_equipo(p),
            Suceso::Firmware(p) => self.evento_firmware(&p),
        }
    }

    fn hacer_tarea(&mut self, t: Tarea) {
        match t {
            Tarea::Dprx { tunel } => match self.dp_mirar(tunel) {
                None if self.tuneles.contains_key(&tunel) => self.en_ms(crate::tuneles::dp::PAUSA_MONITOR_MS, t),
                None => {}
                Some(Ok(())) => self.dp_activo(tunel),
                Some(Err(f)) => {
                    let Some(entrada) = self.tuneles.get(&tunel).map(|t| t.origen) else { return };
                    self.avisar(format!("el monitor de la entrada DP {} no negoció: {}", entrada.p, f));
                    self.dp_perdido(entrada);
                }
            },
            Tarea::SoltarReserva { grupo } => self.soltar_reserva(grupo),
            Tarea::PedidoAncho { ad, quedan } => self.pedido_ancho(ad, quedan),
            Tarea::BarrerFirmware => self.barrer_firmware(),
            Tarea::Seguir => {}
        }
    }

    fn conexion(&mut self, ruta: u64, puerto: u8, quitado: bool) {
        let Some(e) = self.topo.por_ruta(ruta) else {
            return self.anotar(format!("aviso de conexión de un enrutador que no está, en {:x}:{}", ruta, puerto));
        };
        let a = Ad { e, p: puerto };
        let x = self.topo.ad(a);
        if puerto > self.topo.ver(e).map_or(0, |x| x.ultimo()) {
            return self.anotar(format!("aviso de conexión de un adaptador que no existe, {:x}:{}", ruta, puerto));
        }
        // El adaptador 0 es el propio enrutador: habla de su xHCI.
        if puerto == 0 {
            if quitado {
                self.xhci_desconectar(e);
            } else if self.topo.ver(e).is_some_and(|x| x.permiso.vale()) {
                let r = self.xhci_conectar(e);
                self.seguir("al conectar el USB del aparato", r);
            }
            return;
        }
        if self.topo.es_subida(a) {
            return;
        }
        if quitado {
            if let Some(remoto) = x.remoto {
                self.quitar_aparato(remoto.e);
                self.estimar_todos();
                self.tunelizar_dp();
            } else if let Some(q) = x.equipo {
                self.equipo_se_fue(q);
            } else if x.es_dp() {
                self.anotar(format!("se quitó el monitor de {:x}:{}", ruta, puerto));
                self.dp_perdido(a);
            }
            self.olvidar_retimers(a);
        } else if x.remoto.is_some() {
            // Los dos carriles avisan: el segundo ya está visto.
        } else if x.es_carril() {
            self.mirar_puerto(a);
        } else if x.es_dp() {
            self.dp_aparecio(a);
        }
    }

    /// Los repetidores de un puerto se van con su cable.
    fn olvidar_retimers(&mut self, a: Ad) {
        if let Ok(x) = self.topo.enr_mut(a.e) {
            x.retimers.retain(|r| r.puerto != a.p);
        }
    }

    // --- Buscar ---

    fn mirar_enrutador(&mut self, e: u32) {
        for a in self.topo.puertos(e) {
            self.mirar_puerto(a);
        }
    }

    /// Ve qué hay en un puerto y, si es un enrutador, lo agrega con todo lo que
    /// tenga detrás.
    pub(crate) fn mirar_puerto(&mut self, a: Ad) {
        if self.topo.es_subida(a) {
            return;
        }
        let x = self.topo.ad(a);
        if x.es(tipo::DP_SALIDA) {
            if self.dp_con_monitor(a) && !self.dp_encendido(a) {
                self.dp_aparecio(a);
            }
            return;
        }
        if !x.es_carril() || (x.pareja.is_some() && x.carril != 0) || x.remoto.is_some() {
            return;
        }
        match self.esperar_enlace(a, false) {
            Ok(true) => {}
            Ok(false) => return,
            Err(f) => return self.anotar(format!("no se sabe si hay algo en el puerto {}: {}", a.p, f)),
        }
        let padre = match self.topo.enr(a.e) {
            Ok(p) => p,
            Err(_) => return,
        };
        let ruta = padre.ruta | u64::from(a.p) << (u32::from(padre.profundidad.min(7)) * 8);
        let e = match self.leer_enrutador(ruta, Some(a.e)) {
            Ok(e) => e,
            Err(f) => {
                self.buscar_retimers(a);
                self.anotar(format!("en {:x} no hay un enrutador: {}", ruta, f));
                if matches!(f.causa, Causa::Ausente | Causa::Protocolo | Causa::Lleno) {
                    self.mirar_equipo(a, ruta);
                }
                return;
            }
        };
        if let Some(q) = x.equipo {
            // Donde había otro equipo ahora hay un aparato.
            self.quitar_equipo(q);
        }
        if let Err(f) = self.configurar_enrutador(e).and_then(|()| self.completar_enrutador(e)) {
            self.avisar(format!("el aparato de {:x} no se pudo configurar: {}", ruta, f));
            self.topo.quitar(e);
            return;
        }
        self.configurar_enlace(a, e);
        self.buscar_retimers(a);
        // Lo que ya venía armado por el firmware del equipo se deja como está.
        if self.andando {
            self.encender_clx(e);
        }
        let r = self.acordar_tmu(e);
        self.seguir("al encender el reloj de un enrutador", r);
        let r = self.configuracion_valida(e);
        self.seguir("al terminar de configurar un enrutador", r);
        self.buscar_retimers(self.topo.subida(e));
        if self.andando {
            let r = self.usb3_de(e);
            self.seguir("al hacer el túnel USB 3", r);
        }
        self.agregar_dp(e);
        if self.andando {
            // Antes que los de atrás: ninguno puede tener PCIe si este no lo tiene.
            self.decidir(e);
        }
        self.mirar_enrutador(e);
        if self.andando {
            self.tunelizar_dp();
        }
    }

    fn configurar_enlace(&mut self, bajada: Ad, e: u32) {
        let sube = self.topo.subida(e);
        self.topo.conectar(bajada, sube);
        if self.topo.ver(e).is_some_and(|x| x.ancho < ancho::DOS) {
            if let Err(f) = self.poner_ancho(e, ancho::DOS) {
                self.anotar(format!("el enlace de {} queda con un carril: {}", e, f));
            }
        }
        let hondo = self.topo.ver(e).is_some_and(|x| x.profundidad > 1 && x.ancho == ancho::DOS);
        if hondo && self.generacion_enlace(sube).is_ok_and(|g| g >= 4) {
            // Los enlaces de antes en la cadena no pueden ser más angostos.
            if let Some(raiz) = self.topo.raiz {
                let puerto = Ad { e: raiz, p: puerto_en(self.topo.ruta(e), 0) };
                self.hacer_simetrico(puerto, sube, false);
            }
        }
        let r = self.enlace_configurado(e, true);
        self.seguir("al marcar un enlace como configurado", r);
    }

    /// Quita un aparato y todo lo que cuelga de él, con sus túneles.
    pub(crate) fn quitar_aparato(&mut self, e: u32) {
        self.marcar_ido(e);
        self.quitar_tuneles_invalidos();
        self.recursos_dp.retain(|a| !self.topo.ido(a.e));
        self.apagar_tmu(e);
        if let Err(f) = self.enlace_configurado(e, false) {
            self.anotar(format!("al soltar el enlace de {}: {}", e, f));
        }
        if let Err(f) = self.poner_ancho(e, ancho::UNO) {
            self.anotar(format!("el enlace de {} no volvió a un carril: {}", e, f));
        }
        self.quitar_rama(e);
        self.limpiar_grupos();
    }

    // --- Túneles ---

    pub(crate) fn quitar_tuneles_invalidos(&mut self) {
        let malos: Vec<u32> = self.tuneles.iter().filter(|(_, t)| self.tunel_invalido(t)).map(|(n, _)| *n).collect();
        for id in malos {
            self.quitar_tunel(id);
        }
    }

    /// Deshace un túnel y reparte lo que deja libre.
    pub(crate) fn quitar_tunel(&mut self, id: u32) {
        let Some(t) = self.deshacer_tunel(id) else { return };
        if t.clase == Clase::Dp {
            self.salir_de_grupo(t.origen);
            if let Err(f) = self.dp_soltar(t.origen) {
                self.anotar(format!("al soltar la entrada DP {}: {}", t.origen.p, f));
            }
            self.hacer_simetrico(t.origen, t.destino, true);
        }
        if matches!(t.clase, Clase::Dp | Clase::Usb3) {
            self.recuperar_usb3(t.origen, t.destino);
        }
    }

    /// El primer adaptador de un tipo que nadie usa.
    fn libre_de(&mut self, e: u32, t: u32) -> Option<Ad> {
        self.topo.puertos_de(e, t).into_iter().find(|a| {
            self.topo.ad(*a).cap_protocolo != 0
                && !match t {
                    tipo::PCIE_ABAJO => self.pcie_encendido(*a),
                    _ => self.usb3_encendido(*a),
                }
        })
    }

    fn usb3_de_todos(&mut self, e: u32) {
        for n in self.topo.rama(e) {
            if self.topo.ruta(n) != 0 {
                let r = self.usb3_de(n);
                self.seguir("al hacer el túnel USB 3", r);
            }
        }
    }

    fn usb3_de(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let (Some(arriba), Some(padre), true) = (x.primero(tipo::USB3_ARRIBA), x.padre, x.enlace_usb4) else { return Ok(()) };
        let arriba = Ad { e, p: arriba };
        if !self.permitidos.usb3 || self.buscar_tunel(Clase::Usb3, None, Some(arriba)).is_some() {
            return Ok(());
        }
        let Some(puerto) = self.topo.bajada_hacia(e) else { return Ok(()) };
        let suyo = self.bajada_de(puerto, tipo::USB3_ABAJO);
        let Some(abajo) = suyo.filter(|a| !self.usb3_encendido(*a)) else { return Ok(()) };
        let en_raiz = self.topo.ruta(padre) == 0;
        if !en_raiz {
            // Sin USB 3 hasta el padre no hay de dónde seguirlo.
            let sube = self.topo.enr(padre)?.primero(tipo::USB3_ARRIBA).map(|p| Ad { e: padre, p });
            if !sube.is_some_and(|a| self.usb3_encendido(a)) {
                return Ok(());
            }
            self.ceder_usb3(abajo, arriba)?;
        }
        let r = self.usb3_entre(abajo, arriba);
        if !en_raiz {
            self.recuperar_usb3(abajo, arriba);
        }
        r
    }

    fn usb3_entre(&mut self, abajo: Ad, arriba: Ad) -> Result<(), Fallo> {
        let libre = self.ancho_libre(abajo, arriba, false)?;
        if libre.arriba < USB3_POCO || libre.abajo < USB3_POCO {
            self.avisar(format!("a USB 3 le quedan {} Mbit/s de subida y {} de bajada", libre.arriba, libre.abajo));
        }
        let t = self.usb3_nuevo(abajo, arriba, libre)?;
        self.guardar_y_encender(t).map(|_| ())
    }

    /// Guarda un túnel y lo enciende; si no se puede, no queda nada de él.
    pub(crate) fn guardar_y_encender(&mut self, t: crate::tuneles::Tunel) -> Result<u32, Fallo> {
        let id = self.guardar_tunel(t);
        match self.encender_tunel(id) {
            Ok(()) => Ok(id),
            Err(f) => {
                if let Some(mut t) = self.tuneles.remove(&id) {
                    self.descartar_tunel(&mut t);
                }
                Err(f)
            }
        }
    }

    /// El puente PCIe de bajada que le toca a un puerto.
    fn pcie_bajada(&mut self, puerto: Ad) -> Option<Ad> {
        let x = self.topo.ver(puerto.e)?;
        let suyo = if x.es_usb4() {
            self.bajada_de(puerto, tipo::PCIE_ABAJO)
        } else if x.ruta == 0 {
            // En los del equipo cada puerto físico tiene su puente fijo.
            let segundo = puerto.p > 2;
            let p = match x.modelo {
                Modelo::CactusRidge | Modelo::AlpineRidge => Some(if segundo { 7 } else { 6 }),
                Modelo::FalconRidge => Some(if segundo { 8 } else { 6 }),
                Modelo::TitanRidge => Some(if segundo { 9 } else { 8 }),
                _ => None,
            };
            p.map(|p| Ad { e: puerto.e, p }).filter(|a| self.topo.ad(*a).es(tipo::PCIE_ABAJO))
        } else {
            None
        };
        match suyo {
            Some(a) if !self.pcie_encendido(a) => Some(a),
            _ => self.libre_de(puerto.e, tipo::PCIE_ABAJO),
        }
    }

    /// Hace el túnel PCIe de un aparato.
    pub(crate) fn pcie_de(&mut self, e: u32) -> Result<(), Fallo> {
        let Some(arriba) = self.topo.enr(e)?.primero(tipo::PCIE_ARRIBA) else { return Ok(()) };
        let arriba = Ad { e, p: arriba };
        if self.buscar_tunel(Clase::Pcie, None, Some(arriba)).is_some() {
            return Ok(());
        }
        let puerto = self.topo.bajada_hacia(e).ok_or_else(|| Fallo::ausente("el puerto del aparato"))?;
        let abajo = self
            .pcie_bajada(puerto)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no queda un puente PCIe libre para el aparato"))?;
        let t = self.pcie_nuevo(abajo, arriba)?;
        self.guardar_y_encender(t)?;
        if let Err(f) = self.pcie_l1(e) {
            self.anotar(format!("sin L1 en los puentes de {}: {}", e, f));
        }
        let r = self.xhci_conectar(e);
        self.seguir("al conectar el USB del aparato", r);
        Ok(())
    }

    /// Le quita PCIe a un aparato.
    pub(crate) fn pcie_quitar(&mut self, e: u32) {
        let Some(arriba) = self.topo.ver(e).and_then(|x| x.primero(tipo::PCIE_ARRIBA)) else { return };
        if let Some(id) = self.buscar_tunel(Clase::Pcie, None, Some(Ad { e, p: arriba })) {
            self.xhci_desconectar(e);
            self.quitar_tunel(id);
        }
    }

    // --- Monitores ---

    fn agregar_dp(&mut self, e: u32) {
        for a in self.topo.puertos_de(e, tipo::DP_ENTRADA) {
            if self.recursos_dp.contains(&a) || !self.dp_disponible(a) {
                continue;
            }
            // Primero las tarjetas gráficas externas: están ahí para usarse.
            if self.topo.ruta(e) != 0 {
                self.recursos_dp.insert(0, a);
            } else {
                self.recursos_dp.push(a);
            }
        }
    }

    fn dp_aparecio(&mut self, a: Ad) {
        if self.dp_encendido(a) || self.recursos_dp.contains(&a) {
            return;
        }
        self.recursos_dp.push(a);
        if self.andando {
            self.tunelizar_dp();
        }
    }

    pub(crate) fn dp_perdido(&mut self, a: Ad) {
        let id = if self.topo.ad(a).es(tipo::DP_ENTRADA) {
            self.buscar_tunel(Clase::Dp, Some(a), None)
        } else {
            self.buscar_tunel(Clase::Dp, None, Some(a))
        };
        if let Some(id) = id {
            self.quitar_tunel(id);
        }
        self.recursos_dp.retain(|x| *x != a);
        self.estimar_todos();
        self.tunelizar_dp();
    }

    /// Une cada entrada DisplayPort libre con una salida que tenga monitor.
    pub(crate) fn tunelizar_dp(&mut self) {
        if !self.permitidos.dp {
            return;
        }
        for entrada in self.recursos_dp.clone() {
            if !self.topo.ad(entrada).es(tipo::DP_ENTRADA) || self.dp_encendido(entrada) {
                continue;
            }
            if let Some(salida) = self.salida_para(entrada) {
                if let Err(f) = self.dp_entre(entrada, salida) {
                    self.avisar(format!(
                        "el monitor de {:x}:{} se queda sin imagen: {}",
                        self.topo.ruta(salida.e),
                        salida.p,
                        f
                    ));
                }
            }
        }
    }

    fn salida_para(&mut self, entrada: Ad) -> Option<Ad> {
        let ruta = self.topo.ruta(entrada.e);
        self.recursos_dp.clone().into_iter().find(|s| {
            if !self.topo.ad(*s).es(tipo::DP_SALIDA) || s.e == entrada.e || self.dp_encendido(*s) {
                return false;
            }
            // De una gráfica externa solo a monitores de su misma cadena: por la
            // raíz pasaría dos veces por los enlaces del equipo.
            let otra = self.topo.ruta(s.e);
            ruta == 0 || otra == 0 || puerto_en(ruta, 0) == puerto_en(otra, 0)
        })
    }

    fn dp_entre(&mut self, entrada: Ad, salida: Ad) -> Result<(), Fallo> {
        // Con los carriles sin unir, el primer monitor va por el segundo.
        let carril = u8::from(!self.tuneles.values().any(|t| t.clase == Clase::Dp));
        self.dp_tomar(entrada)?;
        let r = self.entrar_en_grupo(entrada, salida).and_then(|()| {
            let r = self.ceder_usb3(entrada, salida).and_then(|()| {
                let libre = self.ancho_libre(entrada, salida, true)?;
                let t = self.dp_nuevo(entrada, salida, carril, libre)?;
                self.guardar_y_encender(t).map(|_| ())
            });
            if r.is_err() {
                self.recuperar_usb3(entrada, salida);
                self.salir_de_grupo(entrada);
            }
            r
        });
        if r.is_err() {
            if let Err(f) = self.dp_soltar(entrada) {
                self.anotar(format!("al soltar la entrada DP {}: {}", entrada.p, f));
            }
        }
        r
    }

    /// El monitor ya negoció: ahora se sabe cuánto ocupa.
    fn dp_activo(&mut self, id: u32) {
        let Some(t) = self.tuneles.get(&id) else { return };
        let (entrada, salida) = (t.origen, t.destino);
        match self.dp_consumido(id) {
            Ok(b) => {
                self.anotar(format!("monitor en marcha por la entrada DP {}: {} Mbit/s", entrada.p, b.arriba.max(b.abajo)));
                self.recuperar_usb3(entrada, salida);
                let r = self.hacer_asimetrico(entrada, salida, b);
                self.seguir("al repartir los carriles para un monitor", r);
                self.estimar_todos();
                self.afinar_tmu();
            }
            Err(f) => {
                self.avisar(format!("no se sabe cuánto ocupa el monitor de la entrada DP {}: {}", entrada.p, f));
                self.quitar_tunel(id);
            }
        }
    }

    // --- Suspender, reanudar y terminar ---

    /// Prepara todo para que el equipo duerma. `profunda` si lo suspende su
    /// firmware. Devuelve lo que no salió bien.
    pub fn suspender(&mut self, profunda: bool) -> Vec<String> {
        let mut notas = Vec::new();
        let por_firmware = self.firmware.is_some();
        let hay_conectados = self.topo.todos().any(|(_, x)| x.ruta != 0);
        self.soltar_red_de_todos();
        if por_firmware {
            self.suspender_firmware(&mut notas);
        } else if let Some(raiz) = self.topo.raiz {
            let monitores: Vec<u32> = self.tuneles.iter().filter(|(_, t)| t.clase == Clase::Dp).map(|(n, _)| *n).collect();
            for id in monitores.into_iter().rev() {
                self.quitar_tunel(id);
            }
            self.recursos_dp.clear();
            self.dormir_rama(raiz, &mut notas);
        }
        self.andando = false;
        self.dormido = true;
        self.tareas.clear();
        self.control.olvidar();
        let despertar = self.opciones.despertar;
        let nhi = self.control.nhi();
        nhi.anunciar_dormida(Dormida { hay_conectados, por_firmware, profunda, despertar });
        notas.extend(nhi.suspender());
        notas
    }

    /// Vuelve a poner todo como estaba, y quita lo que se fue mientras dormía.
    pub fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let mut r = self.control.nhi().reanudar()?;
        self.dormido = false;
        self.control.olvidar();
        let hecho = if self.firmware.is_some() { self.reanudar_firmware() } else { self.reanudar_software() };
        if let Err(f) = hecho {
            // Con el enrutador del equipo sin contestar no queda nada que salvar.
            r.notas.push(format!("el dominio se vuelve a armar desde cero: {}", f));
            r.retomado = true;
            self.vaciar();
            self.arrancar()?;
        }
        self.reanudar_equipos();
        Ok(r)
    }

    fn reanudar_software(&mut self) -> Result<(), Fallo> {
        let raiz = self.topo.raiz.ok_or_else(|| Fallo::ausente("el enrutador del equipo"))?;
        if !self.topo.enr(raiz)?.es_usb4() {
            self.reiniciar_raiz(raiz)?;
        }
        self.despertar_rama(raiz)?;
        self.quitar_tuneles_invalidos();
        for e in self.topo.rama(raiz) {
            // El de más arriba de los idos se lleva a los de abajo.
            if self.topo.hay(e) && self.topo.ido(e) {
                self.quitar_aparato(e);
            }
        }
        self.restaurar_enlaces(raiz);
        // El firmware del equipo pudo hacer los suyos al despertar.
        let mut pausa_usb3 = false;
        for t in self.descubrir_tuneles(false).into_iter().rev() {
            pausa_usb3 |= t.clase == Clase::Usb3;
            self.desechar_tunel(t);
        }
        for id in self.tuneles.keys().copied().collect::<Vec<_>>() {
            let clase = self.tuneles.get(&id).map(|t| t.clase);
            if clase == Some(Clase::Usb3) && core::mem::take(&mut pausa_usb3) {
                // El xHCI necesita ver que se fue antes de volver a verlo.
                espera::pausa_ms(500);
            }
            if let Err(f) = self.encender_tunel(id) {
                self.avisar(format!("un túnel no volvió después de dormir: {}", f));
                self.quitar_tunel(id);
            }
        }
        if !self.tuneles.is_empty() {
            // Que el núcleo encuentre los enlaces PCIe ya arriba.
            espera::pausa_ms(100);
        }
        self.andando = true;
        for e in self.topo.rama(raiz) {
            self.agregar_dp(e);
            for a in self.topo.puertos(e) {
                self.mirar_puerto(a);
            }
        }
        self.tunelizar_dp();
        Ok(())
    }

    fn restaurar_enlaces(&mut self, raiz: u32) {
        for e in self.topo.rama(raiz) {
            if e != raiz {
                let cual = self.topo.ver(e).map_or(ancho::UNO, |x| x.ancho);
                if let Err(f) = self.poner_ancho(e, cual) {
                    self.anotar(format!("el enlace de {} no volvió a su ancho: {}", e, f));
                }
                let r = self.enlace_configurado(e, true);
                self.seguir("al marcar un enlace después de dormir", r);
                self.encender_clx(e);
                let r = self.acordar_tmu(e);
                self.seguir("al encender el reloj después de dormir", r);
                let r = self.configuracion_valida(e);
                self.seguir("al configurar un enrutador después de dormir", r);
            }
            for a in self.topo.puertos(e) {
                if self.topo.ad(a).equipo.is_some() {
                    let r = self.puerto_entre_equipos(a, true);
                    self.seguir("al marcar el puerto de otro equipo", r);
                }
            }
        }
    }

    /// Olvida todo lo conocido sin tocar los enrutadores.
    pub(crate) fn vaciar(&mut self) {
        for q in self.equipos.keys().copied().collect::<Vec<_>>() {
            self.quitar_equipo(q);
        }
        for (_, x) in self.topo.todos().filter(|(_, x)| x.ruta != 0) {
            let (uuid, titulo) = (x.uuid, x.titulo());
            self.novedades.push_back(crate::dominio::Novedad::Desconectado { uuid, titulo });
        }
        self.tuneles.clear();
        self.recursos_dp.clear();
        for g in &mut self.grupos {
            *g = Default::default();
        }
        self.tareas.clear();
        self.topo.vaciar();
        self.firmware = None;
        self.andando = false;
    }

    /// Deja de administrar el dominio. Los túneles PCIe, USB 3 y de monitores
    /// siguen: lo conectado no se entera.
    pub fn detener(&mut self) {
        self.soltar_red_de_todos();
        self.detener_firmware();
        self.andando = false;
        self.dormido = true;
        self.tareas.clear();
    }

    /// El controlador del NHI ya no está.
    pub fn ausente(&mut self) -> bool {
        self.control.nhi().ausente()
    }
}
