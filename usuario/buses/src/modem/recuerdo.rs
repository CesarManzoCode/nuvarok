//! Lo que un aparato hace con lo guardado (`guardado`) y lo que enseña a los
//! clientes (`modem::mando`).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use modem::mando::{Conectada, InfoModem, pin, sim};
use modem::sms;
use modem::{Apn, Clase, ErrorModem, EstadoSim, OpPin, R};
use nv::tiempo::monotonico;

use super::aparato::{Aparato, Deseada};
use super::guardado::{Ajustes, Conexion};
use super::ordenes::{preferir_bandas, preferir_tecnologias};

use biblioteca as nv;

/// Lo que vale una foto del estado antes de volver a preguntarle al módem.
const FRESCA_NS: i64 = 3_000_000_000;

impl Aparato {
    /// Con qué nombre se guarda lo suyo: el IMEI, o dónde está si no lo dice.
    fn clave(&self) -> String {
        if self.identidad.imei.is_empty() { self.ubicacion.clone() } else { self.identidad.imei.clone() }
    }

    fn guardados(&self) -> Ajustes {
        let clave = self.clave();
        self.guardado.borrow().de(&clave).cloned().unwrap_or(Ajustes { modem: clave, ..Ajustes::default() })
    }

    fn escribir_guardado(&mut self) {
        let r = self.guardado.borrow().escribir();
        if let Err(t) = r {
            self.anotar(format!("no se guardó: {}", t));
        }
    }

    /// Cambia lo guardado de este módem y lo escribe.
    pub fn recordar(&mut self, cambio: impl FnOnce(&mut Ajustes)) {
        let mut a = self.guardados();
        cambio(&mut a);
        self.guardado.borrow_mut().poner(a);
        self.info_en = 0;
        self.escribir_guardado();
    }

    /// Lo guardado, al abrir el módem o cuando llega el almacén.
    pub fn aplicar_guardado(&mut self) {
        if self.principal.is_none() {
            return;
        }
        self.ingresar_pin_guardado();
        let clave = self.clave();
        let Some(a) = self.guardado.borrow().de(&clave).cloned() else { return };
        self.itinerancia = a.itinerancia;
        self.despertar = a.despertar;
        let mut hecho = Vec::new();
        if let Some(p) = &mut self.principal {
            let v: Vec<&str> = a.red.split_whitespace().collect();
            if !v.is_empty() {
                hecho.push(("las tecnologías", preferir_tecnologias(p.as_mut(), &v)));
            }
            let v: Vec<&str> = a.bandas.split_whitespace().collect();
            if !v.is_empty() {
                hecho.push(("las bandas", preferir_bandas(p.as_mut(), &v)));
            }
            if !a.operador.is_empty() {
                hecho.push(("el operador", p.registrar(Some(&a.operador))));
            }
            if a.radio_apagada {
                hecho.push(("apagar la radio", p.radio(Some(false)).map(drop)));
            }
        }
        for (que, r) in hecho {
            if let Err(e) = r {
                self.anotar(format!("al poner {} guardado: {}", que, e));
            }
        }
        let ahora = monotonico();
        for c in a.conexiones.iter().filter(|c| c.automatica) {
            if !self.deseadas.iter().any(|d| d.sesion == c.sesion) {
                self.deseadas.push(Deseada::nueva(c.sesion, c.apn.clone(), ahora));
            }
        }
    }

    /// El ICCID; se pide otra vez si al abrir la SIM todavía no lo daba.
    fn iccid(&mut self) -> String {
        if self.identidad.iccid.is_empty()
            && let Some(Ok(i)) = self.principal.as_mut().map(|p| p.identidad())
        {
            self.identidad = i;
        }
        self.identidad.iccid.clone()
    }

    /// Solo con la SIM que lo tiene guardado y con intentos de sobra: nunca se
    /// gasta el último. Si no vale, se olvida.
    pub fn ingresar_pin_guardado(&mut self) {
        let Some(Ok(EstadoSim::PinRequerido(quedan))) = self.principal.as_mut().map(|p| p.sim()) else { return };
        if quedan.is_some_and(|n| n < 2) {
            return;
        }
        let iccid = self.iccid();
        let Some(guardado) = self.guardado.borrow().pin(&iccid).map(|p| String::from_utf8_lossy(p).into_owned()) else { return };
        let Some(p) = &mut self.principal else { return };
        match p.pin(&OpPin::Ingresar(guardado)) {
            Ok(()) => {
                self.anotar(String::from("SIM abierta con el PIN guardado"));
                if let Some(Ok(i)) = self.principal.as_mut().map(|p| p.identidad()) {
                    self.identidad = i;
                }
                self.reintentar_ya();
            }
            Err(e) => {
                if matches!(e.clase, Clase::Pin | Clase::Rechazado) {
                    self.guardado.borrow_mut().olvidar_pin(&iccid);
                    self.escribir_guardado();
                }
                self.anotar(format!("el PIN guardado: {}", e));
            }
        }
    }

    fn reintentar_ya(&mut self) {
        let ahora = monotonico();
        for d in self.deseadas.iter_mut().filter(|d| !d.conectada) {
            d.reintentar(ahora);
        }
        self.info_en = 0;
    }

    /// `que`: `mando::pin::*`.
    pub fn pin(&mut self, que: u32, uno: &str, otro: &str, recordar: bool) -> R<String> {
        let iccid = self.iccid();
        if que == pin::OLVIDAR {
            let habia = self.guardado.borrow_mut().olvidar_pin(&iccid);
            self.info_en = 0;
            self.escribir_guardado();
            return Ok(String::from(if habia { "PIN olvidado" } else { "no había PIN guardado" }));
        }
        let (op, queda) = match que {
            pin::INGRESAR => (OpPin::Ingresar(uno.to_string()), Some(uno)),
            pin::DESBLOQUEAR => (OpPin::Desbloquear { puk: uno.to_string(), nuevo: otro.to_string() }, Some(otro)),
            pin::CAMBIAR => (OpPin::Cambiar { viejo: uno.to_string(), nuevo: otro.to_string() }, Some(otro)),
            pin::EXIGIR => (OpPin::Exigir { exigir: true, pin: uno.to_string() }, Some(uno)),
            pin::NO_EXIGIR => (OpPin::Exigir { exigir: false, pin: uno.to_string() }, None),
            _ => return Err(ErrorModem::nuevo(Clase::Argumento, "operación de PIN desconocida")),
        };
        self.protocolo()?.pin(&op)?;
        let iccid = self.iccid();
        let tenia = self.guardado.borrow().pin(&iccid).is_some();
        match queda {
            Some(p) if recordar || tenia => self.guardado.borrow_mut().poner_pin(&iccid, p.as_bytes()),
            Some(_) => {}
            None => {
                self.guardado.borrow_mut().olvidar_pin(&iccid);
            }
        }
        if recordar || tenia {
            self.escribir_guardado();
        }
        self.reintentar_ya();
        if recordar && iccid.is_empty() {
            return Ok(String::from("hecho; el módem no dice el ICCID, así que el PIN no se guardó"));
        }
        Ok(String::from("hecho"))
    }

    /// Conectar por orden del usuario: queda guardada y se levanta sola.
    pub fn querer(&mut self, sesion: u8, apn: Apn) -> R<String> {
        let r = self.conectar(sesion, apn.clone());
        // Se guarda también si este intento falló: queda pendiente.
        if self.deseadas.iter().any(|d| d.sesion == sesion) {
            self.recordar(|a| {
                a.conexiones.retain(|c| c.sesion != sesion);
                a.conexiones.push(Conexion { sesion, apn, automatica: true });
            });
        }
        r
    }

    /// Desconectar por orden del usuario: se recuerda el APN, no se levanta sola.
    pub fn dejar(&mut self, sesion: u8) {
        self.desconectar(sesion);
        self.recordar(|a| {
            for c in a.conexiones.iter_mut().filter(|c| c.sesion == sesion) {
                c.automatica = false;
            }
        });
    }

    /// Lo que se enseña, preguntándole al módem como mucho cada `FRESCA_NS`.
    pub fn info(&mut self) -> InfoModem {
        let ahora = monotonico();
        if self.info_en != 0 && ahora.saturating_sub(self.info_en) < FRESCA_NS {
            return self.info.clone();
        }
        let mut i = InfoModem {
            nombre: self.nombre.clone(),
            modelo: format!("{} {}", self.identidad.fabricante, self.identidad.modelo).trim().to_string(),
            sim: sim::DESCONOCIDA,
            sim_texto: String::from("desconocida"),
            itinerancia: self.itinerancia,
            despertar: self.despertar,
            ..InfoModem::default()
        };
        if i.modelo.is_empty() {
            i.modelo = self.modelo();
        }
        if let Some(p) = &mut self.principal {
            i.protocolo = String::from(p.nombre());
            match p.sim() {
                Ok(s) => {
                    i.sim = match s {
                        EstadoSim::Desconocido => sim::DESCONOCIDA,
                        EstadoSim::Ausente => sim::AUSENTE,
                        EstadoSim::PinRequerido(_) => sim::PIDE_PIN,
                        EstadoSim::PukRequerido(_) => sim::PIDE_PUK,
                        EstadoSim::Lista => sim::LISTA,
                        _ => sim::OTRA,
                    };
                    i.sim_texto = s.texto();
                }
                Err(e) => i.sim_texto = e.texto,
            }
            if let Ok((fisico, encendida)) = p.radio(None) {
                (i.radio_fisica, i.radio) = (fisico, encendida);
            }
            match p.registro() {
                Ok(r) => {
                    i.registrado = r.estado.registrado();
                    i.registro = String::from(r.estado.texto());
                    i.operador = if r.nombre.is_empty() { r.operador } else { r.nombre };
                    i.tecnologia = String::from(r.tecnologia.texto());
                }
                Err(e) => i.registro = e.texto,
            }
            match p.senal() {
                Ok(s) => (i.barras, i.senal) = (u32::from(s.barras()), s.texto()),
                Err(e) => i.senal = e.texto,
            }
        } else {
            i.registro = String::from("ningún puerto de control contesta");
        }
        i.imei = self.identidad.imei.clone();
        let iccid = self.identidad.iccid.clone();
        i.pin_guardado = self.guardado.borrow().pin(&iccid).is_some();
        for d in &self.deseadas {
            i.conexiones.push(Conectada {
                sesion: d.sesion,
                apn: d.apn.nombre.clone(),
                conectada: d.conectada,
                config: if d.conectada { d.config.texto() } else { String::new() },
            });
        }
        // Las guardadas que el usuario desconectó, para volver a levantarlas.
        for c in self.guardados().conexiones {
            if !i.conexiones.iter().any(|x| x.sesion == c.sesion) {
                i.conexiones.push(Conectada { sesion: c.sesion, apn: c.apn.nombre, conectada: false, config: String::new() });
            }
        }
        self.info = i.clone();
        self.info_en = ahora;
        i
    }

    /// Vuelve a levantar una conexión guardada, con su usuario y su clave.
    pub fn apn_guardado(&self, sesion: u8) -> Option<Apn> {
        self.guardados().conexiones.into_iter().find(|c| c.sesion == sesion).map(|c| c.apn)
    }

    /// Los mensajes, con los largos unidos, y los que no se entienden.
    pub fn mensajes(&mut self) -> R<Vec<(Vec<u32>, sms::Mensaje)>> {
        let guardados = self.protocolo()?.sms_listar()?;
        let mut sueltos = Vec::new();
        let mut malos = Vec::new();
        for g in guardados {
            match sms::leer(&g.pdu) {
                Ok(m) => sueltos.push((g.indice, m)),
                Err(e) => malos.push((
                    alloc::vec![g.indice],
                    sms::Mensaje { numero: String::new(), fecha: String::new(), texto: format!("no se entiende: {}", e), parte: None, informe: false },
                )),
            }
        }
        let mut r = sms::unir(sueltos);
        r.extend(malos);
        Ok(r)
    }

    pub fn sms_mandar(&mut self, numero: &str, texto: &str) -> R<String> {
        let referencia = (monotonico() / 1_000_000) as u8;
        let partes = sms::armar(numero, texto, referencia)?;
        let n = partes.len();
        for p in partes {
            self.protocolo()?.sms_enviar(&p)?;
        }
        Ok(format!("enviado en {} mensaje(s)", n))
    }
}
