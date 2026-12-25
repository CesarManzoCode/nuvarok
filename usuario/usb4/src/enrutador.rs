//! Un enrutador: leerlo, configurarlo, ponerlo en el árbol, dormirlo y
//! despertarlo.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera};

use crate::dominio::{Dominio, Novedad};
use crate::registros::{PROFUNDIDAD_TBT, PROFUNDIDAD_USB4, SALTO_MINIMO, ad, capacidad, enr, eventos, puerto, sacar, tipo};
use crate::topologia::{Ad, Enrutador, Modelo, Permiso, ancho, profundidad, puerto_en};

const INTEL: u16 = 0x8086;

/// Con qué puede despertar un enrutador dormido.
#[derive(Clone, Copy, Debug, Default)]
pub struct Despertar {
    pub conexion: bool,
    pub usb4: bool,
    pub usb3: bool,
    pub pcie: bool,
    pub dp: bool,
}

/// Generación y modelo de un Thunderbolt por su identificador. Uno desconocido
/// se trata como de primera generación, que es lo que menos supone.
fn reconocer(fabricante: u16, dispositivo: u16) -> (u8, Modelo) {
    if fabricante != INTEL {
        return (1, Modelo::Otro);
    }
    match dispositivo {
        0x1513 => (1, Modelo::LightRidge),
        0x151A => (1, Modelo::EagleRidge),
        0x1549 => (1, Modelo::PortRidge),
        0x1547 | 0x1548 => (1, Modelo::CactusRidge),
        0x151B | 0x1567 | 0x1569 => (1, Modelo::Otro),
        0x157E => (2, Modelo::Otro),
        0x156B | 0x156D => (2, Modelo::FalconRidge),
        0x1576 | 0x1578 | 0x15C0 | 0x15D3 | 0x15DA => (3, Modelo::AlpineRidge),
        0x15E7 | 0x15EA | 0x15EF => (3, Modelo::TitanRidge),
        0x8A0D | 0x8A17 => (3, Modelo::IceLake),
        0x9A1B | 0x9A1D | 0x9A1F | 0x9A21 => (4, Modelo::TigerLake),
        _ => (1, Modelo::Otro),
    }
}

impl Dominio {
    // --- Capacidades ---

    /// La capacidad que sigue en el espacio de un enrutador; 0 al terminar.
    fn siguiente_cap_enr(&mut self, e: u32, desde: u32) -> Result<u32, Fallo> {
        if desde == 0 {
            return Ok(self.topo.enr(e)?.cabecera[1] & 0xFF);
        }
        let mut v = [0; 2];
        self.leer_enr(e, desde, &mut v)?;
        let siguiente = match (v[0] >> 8) as u8 {
            capacidad::ENR_TMU => v[0] & 0xFF,
            // Las largas dicen 0 en el largo y siguen en la segunda palabra.
            capacidad::ENR_PROPIA if v[0] >> 24 == 0 => v[1] & 0xFFFF,
            capacidad::ENR_PROPIA => v[0] & 0xFF,
            otra => return Err(Fallo::protocolo(format!("capacidad {:#x} desconocida en {:#x} del enrutador", otra, desde))),
        };
        Ok(if siguiente >= 0xFFFF { 0 } else { siguiente })
    }

    /// Todas las capacidades de un enrutador de una pasada.
    fn capacidades_enr(&mut self, e: u32) -> Result<(), Fallo> {
        let mut donde = 0;
        for _ in 0..64 {
            donde = self.siguiente_cap_enr(e, donde)?;
            if donde == 0 {
                return Ok(());
            }
            let v = self.enr1(e, donde)?;
            let x = self.topo.enr_mut(e)?;
            let lugar = match ((v >> 8) as u8, (v >> 16) as u8) {
                (capacidad::ENR_TMU, _) => &mut x.cap_tmu,
                (capacidad::ENR_PROPIA, capacidad::PROPIA_EVENTOS) => &mut x.cap_eventos,
                (capacidad::ENR_PROPIA, capacidad::PROPIA_TIEMPO) => &mut x.cap_tiempo,
                (capacidad::ENR_PROPIA, capacidad::PROPIA_BAJO_CONSUMO) => &mut x.cap_bajo_consumo,
                (capacidad::ENR_PROPIA, capacidad::PROPIA_ENLACE) => &mut x.cap_lc,
                _ => continue,
            };
            if *lugar == 0 {
                *lugar = donde;
            }
        }
        Err(Fallo::protocolo("la lista de capacidades del enrutador no termina"))
    }

    fn capacidades_ad(&mut self, a: Ad, primera: u32) -> Result<(), Fallo> {
        // Light Ridge y Eagle Ridge solo dejan recorrerla con esto abierto.
        let acceso = match self.topo.enr(a.e)?.modelo {
            Modelo::LightRidge => Some(0x26),
            Modelo::EagleRidge => Some(0x2A),
            _ => None,
        };
        if let Some(r) = acceso {
            self.cambiar_enr(a.e, r, 0, 1 << 20)?;
        }
        let mut donde = primera;
        let mut r = Ok(());
        for n in 0..64 {
            if donde == 0 {
                break;
            }
            let v = match self.ad1(a, donde) {
                Ok(v) => v,
                Err(f) => {
                    r = Err(f);
                    break;
                }
            };
            self.topo.cambiar(a, |x| {
                let lugar = match (v >> 8) as u8 {
                    capacidad::AD_CARRIL => &mut x.cap_carril,
                    capacidad::AD_TIEMPO => &mut x.cap_tmu,
                    capacidad::AD_PROTOCOLO => &mut x.cap_protocolo,
                    capacidad::AD_USB4 => &mut x.cap_usb4,
                    _ => return,
                };
                if *lugar == 0 {
                    *lugar = donde;
                }
            });
            donde = v & 0xFF;
            if n == 63 {
                r = Err(Fallo::protocolo(format!("la lista de capacidades del adaptador {} no termina", a.p)));
            }
        }
        if let Some(reg) = acceso {
            self.cambiar_enr(a.e, reg, 1 << 20, 0)?;
        }
        r
    }

    // --- Alta ---

    /// Lee el enrutador de `ruta` y lo pone en el árbol, todavía sin
    /// configurar. Falla con `Ausente` si ahí no contesta un enrutador (puede ser
    /// otro equipo) y con `Lleno` si la cadena ya es demasiado larga.
    pub(crate) fn leer_enrutador(&mut self, ruta: u64, padre: Option<u32>) -> Result<u32, Fallo> {
        if let Some(padre) = padre {
            let bajada = Ad { e: padre, p: puerto_en(ruta, self.topo.enr(padre)?.profundidad) };
            // Un puerto recién conectado viene cerrado.
            self.abrir_puerto(bajada)?;
        }
        let nivel = profundidad(ruta);
        let subida = self.control.puerto_de_subida(ruta)?;
        let mut c = [0u32; 5];
        self.control.leer(ruta, 0, crate::registros::Espacio::Enrutador, 0, &mut c)?;
        let (fabricante, dispositivo) = (c[0] as u16, (c[0] >> 16) as u16);
        let version = (c[4] >> 29) as u8;
        let (mut generacion, modelo) = reconocer(fabricante, dispositivo);
        if version >= 1 {
            generacion = 4;
        } else if modelo == Modelo::Otro && generacion == 1 {
            self.anotar(format!("enrutador Thunderbolt {:04x}:{:04x} desconocido: se trata como de primera generación", fabricante, dispositivo));
        }
        let raiz_usb4 = self.topo.raiz.and_then(|r| self.topo.ver(r)).is_some_and(|x| x.es_usb4());
        let tope = if version >= 1 || raiz_usb4 { PROFUNDIDAD_USB4 } else { PROFUNDIDAD_TBT };
        if nivel > tope {
            return Err(Fallo::nuevo(Causa::Lleno, format!("la ruta {:x} pasa de {} enrutadores en cadena", ruta, tope)));
        }
        let ultimo = (c[1] >> 14 & 0x3F) as u8;
        if subida > ultimo {
            return Err(Fallo::protocolo(format!("el enrutador sube por el adaptador {} y tiene {}", subida, ultimo)));
        }
        let revision = (c[1] >> 24) as u8;
        // Lo que se le va a escribir: por dónde sube, su nivel y su ruta.
        c[1] = c[1] & !(0x3F << 8 | 0x7 << 20) | u32::from(subida) << 8 | u32::from(nivel) << 20;
        c[2] = ruta as u32;
        c[3] = (ruta >> 32) as u32 & 0x7FFF_FFFF;
        let mut x = Enrutador {
            ruta,
            padre,
            profundidad: nivel,
            subida,
            cabecera: c,
            fabricante,
            dispositivo,
            revision,
            usb4: version,
            generacion,
            modelo,
            permiso: if ruta == 0 { Permiso::Dado } else { Permiso::Pendiente },
            ..Enrutador::default()
        };
        x.con_adaptadores(ultimo);
        let e = self.topo.agregar(x);
        if let Err(f) = self.capacidades_enr(e) {
            self.topo.quitar(e);
            return Err(f);
        }
        Ok(e)
    }

    /// Lo enumera: desde aquí contesta por su ruta y avisa de sus conexiones.
    pub(crate) fn configurar_enrutador(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr_mut(e)?;
        x.cabecera[3] |= enr::CS_3_VALIDO;
        let usb4 = x.usb4;
        if usb4 != 0 {
            let version = if usb4 < 2 { enr::CMUV_V1 } else { enr::CMUV_V2 };
            // Reparte los avisos cada 10 ms y dice la versión del administrador.
            x.cabecera[4] = x.cabecera[4] & 0xFFFF_0000 | version << 8 | 0x0A;
            let c = x.cabecera;
            self.escribir_enr(e, enr::CS_1, &c[1..5])?;
            return self.preparar_usb4(e);
        }
        if x.cap_eventos == 0 {
            return Err(Fallo::protocolo("un enrutador Thunderbolt sin la capacidad de avisos"));
        }
        let c = x.cabecera;
        self.escribir_enr(e, enr::CS_1, &c[1..4])?;
        self.avisos_tbt(e, true)
    }

    /// Dice al enrutador USB4 qué túneles va a tener.
    fn preparar_usb4(&mut self, e: u32) -> Result<(), Fallo> {
        let Some(bajada) = self.topo.bajada_hacia(e) else { return Ok(()) };
        let estado = self.enr1(e, enr::CS_6)?;
        let enlace_usb4 = self.enlace_es_usb4(bajada);
        self.topo.enr_mut(e)?.enlace_usb4 = enlace_usb4;
        let mut xhci = estado & enr::CS_6_XHCI_INTERNO != 0;
        let padre = self.topo.enr(bajada.e)?;
        let (usb3, pcie) = (padre.primero(tipo::USB3_ABAJO).is_some(), padre.primero(tipo::PCIE_ABAJO).is_some());
        let mut bits = 0;
        if self.permitidos.usb3 && enlace_usb4 && usb3 {
            bits |= enr::CS_5_TUNEL_USB3;
            xhci = false;
        }
        if self.permitidos.pcie && pcie {
            bits |= enr::CS_5_TUNEL_PCIE;
            // Sin túnel USB 3, su xHCI interno se usa por PCIe.
            if xhci {
                bits |= enr::CS_5_XHCI_INTERNO;
            }
        }
        self.cambiar_enr(e, enr::CS_5, enr::CS_5_SIN_TBT3, bits)
    }

    /// Le dice al enrutador que su configuración está completa.
    pub(crate) fn configuracion_valida(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if !x.es_usb4() || x.ruta == 0 {
            return Ok(());
        }
        self.cambiar_enr(e, enr::CS_5, 0, enr::CS_5_CONFIGURACION_VALIDA)?;
        let listo = enr::CS_6_CONFIGURACION_LISTA;
        self.esperar_enr(e, "el enrutador al aceptar su configuración", enr::CS_6, listo, listo, 50).map(|_| ())
    }

    /// Enciende o apaga los avisos de conexión de un Thunderbolt.
    fn avisos_tbt(&mut self, e: u32, encender: bool) -> Result<(), Fallo> {
        let x = self.topo.enr_mut(e)?;
        if x.es_usb4() {
            return Ok(());
        }
        x.cabecera[4] |= 0xFF;
        let (cuarta, cap, modelo) = (x.cabecera[4], x.cap_eventos, x.modelo);
        self.escribir_enr(e, 4, &[cuarta])?;
        if !encender {
            return self.cambiar_enr(e, cap + eventos::CONTROL, 0, eventos::CONTROL_APAGADOS);
        }
        // Los primeros no tienen USB y Alpine Ridge sí lo quiere encendido.
        let sin_usb = !matches!(modelo, Modelo::LightRidge | Modelo::EagleRidge | Modelo::PortRidge | Modelo::AlpineRidge);
        let poner = if sin_usb { eventos::CONTROL_SIN_USB } else { 0 };
        self.cambiar_enr(e, cap + eventos::CONTROL, eventos::CONTROL_APAGADOS, poner)
    }

    fn leer_uuid(&mut self, e: u32) -> Result<(), Fallo> {
        let palabras = if self.topo.enr(e)?.es_usb4() {
            let mut v = [0; 2];
            self.leer_enr(e, enr::CS_7, &mut v)?;
            self.topo.enr_mut(e)?.uid = u64::from(v[1]) << 32 | u64::from(v[0]);
            None
        } else {
            match self.lc_uuid(e) {
                Ok(v) => Some(v),
                Err(f) if f.causa == Causa::NoSoportado => None,
                Err(f) => return Err(f),
            }
        };
        let x = self.topo.enr_mut(e)?;
        let palabras = palabras.unwrap_or([x.uid as u32, (x.uid >> 32) as u32, u32::MAX, u32::MAX]);
        for (b, p) in x.uuid.chunks_exact_mut(4).zip(palabras) {
            b.copy_from_slice(&p.to_le_bytes());
        }
        Ok(())
    }

    /// Lee todo lo demás del enrutador y de sus adaptadores.
    pub(crate) fn completar_enrutador(&mut self, e: u32) -> Result<(), Fallo> {
        if self.topo.enr(e)?.es_usb4() {
            if let Err(f) = self.pedir_creditos(e) {
                self.anotar(format!("no se supo cuántos búferes quiere el enrutador {}: {}", e, f));
            }
        }
        if let Err(f) = self.leer_drom(e) {
            self.anotar(format!("no se pudo leer la DROM del enrutador {}: {}", e, f));
        }
        self.leer_uuid(e)?;
        for a in self.topo.puertos(e) {
            if !self.topo.ad(a).deshabilitado {
                self.leer_adaptador(a)?;
            }
        }
        self.aplicar_rarezas(e);
        self.revisar_creditos(e);
        self.emparejar_carriles(e);
        self.leer_enlace(e)?;
        self.iniciar_enlace(e)?;
        self.iniciar_clx(e);
        self.iniciar_tmu(e)?;
        for a in self.topo.puertos(e) {
            if self.topo.ad(a).cap_usb4 != 0 {
                self.cambiar_ad(a, ad::CS_5, ad::CS_5_SIN_CALIENTE, 0)?;
            }
        }
        self.leer_nvm(e);
        let x = self.topo.enr(e)?;
        let (uuid, titulo, ruta) = (x.uuid, x.titulo(), x.ruta);
        let resumen = format!(
            "{}: {} {:04x}:{:04x} revisión {}, {} adaptadores, uid {:016x}, NVM {}",
            titulo,
            if x.es_usb4() { format!("USB4 v{}", x.usb4) } else { format!("Thunderbolt {}", x.generacion) },
            x.fabricante,
            x.dispositivo,
            x.revision,
            x.ultimo(),
            x.uid,
            x.nvm.map_or(alloc::string::String::from("sin leer"), |(a, b)| format!("{:x}.{:x}", a, b)),
        );
        self.anotar(resumen);
        if ruta != 0 {
            self.novedades.push_back(Novedad::Conectado { uuid, titulo });
        }
        Ok(())
    }

    fn leer_adaptador(&mut self, a: Ad) -> Result<(), Fallo> {
        let mut c = [0; 8];
        match self.leer_ad(a, 0, &mut c) {
            Ok(()) => {}
            // Así contesta uno que el chip no tiene.
            Err(f) if f.causa == Causa::NoSoportado => {
                self.topo.cambiar(a, |x| x.deshabilitado = true);
                return Ok(());
            }
            Err(f) => return Err(f),
        }
        self.topo.cambiar(a, |x| {
            x.tipo = c[2] & 0x00FF_FFFF;
            x.contadores = (c[1] >> 8 & 0x7FF) as u16;
            x.cs4 = c[4];
            x.salto_entrada = (c[5] & 0x7FF) as u16;
            x.salto_salida = (c[5] >> 11 & 0x7FF) as u16;
            x.creditos = (c[4] >> 20 & 0x3FF) as u16;
        });
        if self.topo.ad(a).tipo == tipo::INACTIVO {
            return Ok(());
        }
        self.capacidades_ad(a, c[1] & 0xFF)?;
        let x = self.topo.ad(a);
        if x.es_carril() {
            if x.cap_carril == 0 {
                self.anotar(format!("el carril {} no dice cómo es su enlace", a.p));
            }
            // Los del canal de control no se reparten a los túneles.
            let mut control = 0;
            if x.cap_usb4 != 0 {
                if let Ok(v) = self.leer_salto(a, 0) {
                    control = (v[0] >> 17 & 0x7F) as u16;
                }
            }
            self.topo.cambiar(a, |x| x.creditos_control = if control == 0 { 2 } else { control });
        }
        Ok(())
    }

    fn aplicar_rarezas(&mut self, e: u32) {
        let Ok(x) = self.topo.enr_mut(e) else { return };
        // El muelle WD19TB de Dell se reprograma al quitarlo y necesita seguir con energía.
        if x.drom_marca == 0x00D4 && matches!(x.drom_modelo, 0xB070 | 0xB071) {
            x.rarezas.forzar_energia = true;
        }
        match (x.fabricante, x.dispositivo) {
            // Goshen Ridge hasta la NVM 27 cuenta mal sus búferes de vídeo.
            (0x8087, 0x0B26) if x.creditos.dp_video == 56 => x.creditos.dp_video = 18,
            // Estos no llegan al USB 3 que anuncian.
            (0x8087, 0x463E | 0x466D | 0xA73E | 0xA76D | 0x7EB2 | 0x7EC2 | 0x7EC3 | 0x5781 | 0x5784 | 0x5786 | 0x57A4) => {
                for a in x.adaptadores.iter_mut().filter(|a| a.es(tipo::USB3_ABAJO)) {
                    a.banda_maxima = 16_376;
                }
                x.rarezas.despierto_con_monitor = matches!(x.dispositivo, 0x5781 | 0x5784);
            }
            (0x0438, 0x0208..=0x020B) => x.rarezas.sin_clx = true,
            _ => {}
        }
    }

    /// Los carriles seguidos son del mismo puerto si la DROM no dijo otra cosa.
    fn emparejar_carriles(&mut self, e: u32) {
        let puertos = self.topo.puertos(e);
        for par in puertos.windows(2) {
            let (a, b) = (self.topo.ad(par[0]), self.topo.ad(par[1]));
            if a.es_carril() && b.es_carril() && a.pareja.is_none() && b.pareja.is_none() {
                let (pa, pb) = (par[0].p, par[1].p);
                self.topo.cambiar(par[0], |x| (x.carril, x.pareja) = (0, Some(pb)));
                self.topo.cambiar(par[1], |x| (x.carril, x.pareja) = (1, Some(pa)));
            }
        }
    }

    // --- Baja ---

    /// Marca como idos a `e` y todo lo que cuelga de él.
    pub(crate) fn marcar_ido(&mut self, e: u32) {
        for n in self.topo.rama(e) {
            for a in self.topo.puertos(n) {
                if let Some(q) = self.topo.ad(a).equipo.and_then(|q| self.equipos.get_mut(&q)) {
                    q.ido = true;
                }
            }
            if let Ok(x) = self.topo.enr_mut(n) {
                x.ido = true;
            }
        }
    }

    /// Quita a `e` del árbol con todo lo que cuelga de él.
    pub(crate) fn quitar_rama(&mut self, e: u32) {
        for n in self.topo.rama(e).into_iter().rev() {
            for a in self.topo.puertos(n) {
                if let Some(q) = self.topo.ad(a).equipo {
                    self.quitar_equipo(q);
                }
            }
            if !self.topo.ido(n) {
                let r = self.avisos_tbt(n, false);
                self.seguir("al apagar los avisos de un enrutador", r);
            }
            if let Some(bajada) = self.topo.bajada_hacia(n) {
                self.topo.desconectar(bajada);
            }
            self.recursos_dp.retain(|a| a.e != n);
            if let Some(x) = self.topo.quitar(n) {
                self.anotar(format!("{} se quitó", x.titulo()));
                if x.ruta != 0 {
                    self.novedades.push_back(Novedad::Desconectado { uuid: x.uuid, titulo: x.titulo() });
                }
            }
        }
    }

    /// Deja sin túneles al enrutador del equipo y suelta sus puertos, para
    /// empezar de cero sin lo que hubiera hecho el firmware del equipo.
    pub(crate) fn reiniciar_raiz(&mut self, e: u32) -> Result<(), Fallo> {
        if self.enr1(e, enr::CS_3)? & enr::CS_3_VALIDO == 0 {
            // Nadie lo había usado.
            return Ok(());
        }
        let x = self.topo.enr(e)?;
        if x.generacion < 2 {
            let ruta = [x.cabecera[2], x.cabecera[3]];
            self.escribir_enr(e, 2, &ruta)?;
            return self.control.reiniciar_enrutador(0);
        }
        for a in self.topo.puertos(e) {
            let x = self.topo.ad(a);
            if x.es_carril() {
                if !self.topo.es_subida(a) {
                    self.reiniciar_puerto(a)?;
                }
                continue;
            }
            match x.tipo {
                _ if x.deshabilitado => continue,
                tipo::USB3_ABAJO | tipo::USB3_ARRIBA => self.encender_usb3(a, false)?,
                tipo::DP_ENTRADA | tipo::DP_SALIDA => self.encender_dp(a, false)?,
                tipo::PCIE_ABAJO | tipo::PCIE_ARRIBA => self.encender_pcie(a, false)?,
                _ => continue,
            }
            for salto in SALTO_MINIMO..=x.salto_entrada {
                self.apagar_salto(a, salto, true)?;
            }
        }
        Ok(())
    }

    /// Corta y vuelve a dar un puerto: lo que está conectado se inicia de nuevo.
    pub(crate) fn reiniciar_puerto(&mut self, a: Ad) -> Result<(), Fallo> {
        if !self.topo.enr(a.e)?.es_usb4() {
            return self.lc_reiniciar_puerto(a);
        }
        if self.topo.ad(a).cap_usb4 == 0 {
            return Ok(());
        }
        let r = self.de_puerto(a, puerto::CS_19)?;
        self.cambiar_ad(a, r, 0, puerto::CS_19_REINICIAR)?;
        espera::pausa_ms(10);
        self.cambiar_ad(a, r, puerto::CS_19_REINICIAR, 0)
    }

    // --- Dormir y despertar ---

    /// Duerme `e` y todo lo de abajo, primero lo de más lejos.
    pub(crate) fn dormir_rama(&mut self, e: u32, notas: &mut Vec<alloc::string::String>) {
        let despertar = self.opciones.despertar;
        let con = Despertar { conexion: despertar, usb4: despertar, usb3: despertar, pcie: despertar, dp: false };
        let rama = self.topo.rama(e);
        for n in &rama {
            // Antes de tocar a los hijos: si no, un aviso los despertaría.
            if let Err(f) = self.apagar_clx(*n).and_then(|_| self.avisos_tbt(*n, false)) {
                notas.push(format!("enrutador {}: {}", n, f));
            }
        }
        for n in rama.into_iter().rev() {
            if self.topo.ido(n) {
                continue;
            }
            if let Err(f) = self.poner_despertar(n, con).and_then(|_| self.dormir_enrutador(n)) {
                notas.push(format!("enrutador {} al dormir: {}", n, f));
            }
        }
    }

    fn dormir_enrutador(&mut self, e: u32) -> Result<(), Fallo> {
        if !self.topo.enr(e)?.es_usb4() {
            return self.lc_dormir(e);
        }
        self.cambiar_enr(e, enr::CS_5, 0, enr::CS_5_DORMIR)?;
        let listo = enr::CS_6_LISTO_PARA_DORMIR;
        self.esperar_enr(e, "el enrutador al prepararse para dormir", enr::CS_6, listo, listo, 500).map(|_| ())
    }

    fn poner_despertar(&mut self, e: u32, con: Despertar) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if !x.es_usb4() {
            return self.lc_despertar(e, con);
        }
        let raiz = x.ruta == 0;
        for a in self.topo.puertos_de(e, tipo::CARRIL) {
            let sube = self.topo.es_subida(a);
            if (raiz && sube) || self.topo.ad(a).cap_usb4 == 0 {
                continue;
            }
            let r = self.de_puerto(a, puerto::CS_19)?;
            let v = self.ad1(a, r)?;
            let configurado = v & puerto::CS_19_CONFIGURADO != 0;
            let mut bits = 0;
            if sube || (con.usb4 && configurado) {
                bits |= puerto::CS_19_DESPERTAR_USB4;
            }
            if !sube && con.conexion {
                bits |= if configurado { puerto::CS_19_DESPERTAR_DESCONEXION } else { puerto::CS_19_DESPERTAR_CONEXION };
            }
            let todos = puerto::CS_19_DESPERTAR_CONEXION | puerto::CS_19_DESPERTAR_DESCONEXION | puerto::CS_19_DESPERTAR_USB4;
            self.escribir_ad(a, r, &[v & !todos | bits])?;
        }
        if raiz {
            return Ok(());
        }
        let mut bits = 0;
        for (si, bit) in [
            (con.usb3, enr::CS_5_DESPERTAR_USB3),
            (con.pcie, enr::CS_5_DESPERTAR_PCIE),
            (con.dp, enr::CS_5_DESPERTAR_DP),
        ] {
            if si {
                bits |= bit;
            }
        }
        self.cambiar_enr(e, enr::CS_5, enr::CS_5_DESPERTAR_USB3 | enr::CS_5_DESPERTAR_PCIE | enr::CS_5_DESPERTAR_DP, bits)
    }

    /// Qué despertó al equipo, si fue algo de este enrutador.
    fn quien_desperto(&mut self, e: u32) {
        let Ok(x) = self.topo.enr(e) else { return };
        if !x.es_usb4() {
            return;
        }
        if x.ruta != 0 {
            if let Ok(v) = self.enr1(e, enr::CS_6) {
                if v & (enr::CS_6_DESPERTO_PCIE | enr::CS_6_DESPERTO_USB3) != 0 {
                    self.anotar(format!("despertó por {} del enrutador {}", if v & enr::CS_6_DESPERTO_PCIE != 0 { "PCIe" } else { "USB 3" }, e));
                }
            }
        }
        for a in self.topo.puertos(e) {
            let Ok(r) = self.de_puerto(a, puerto::CS_18) else { continue };
            match self.ad1(a, r) {
                Ok(v) if v & puerto::CS_18_DESPERTO != 0 => {
                    let porque = match sacar(v, puerto::CS_18_DESPERTO) {
                        n if n & 1 != 0 => "una conexión",
                        n if n & 2 != 0 => "una desconexión",
                        _ => "una señal USB4",
                    };
                    self.anotar(format!("despertó por {} en el adaptador {} del enrutador {}", porque, a.p, e));
                }
                _ => {}
            }
        }
    }

    /// Vuelve a poner en marcha un enrutador y lo de abajo. Lo que ya no está, o
    /// es otro, queda marcado como ido. El error es del propio `e`.
    pub(crate) fn despertar_rama(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        let (ruta, usb4, uid) = (x.ruta, x.es_usb4(), x.uid);
        if ruta != 0 {
            self.control.puerto_de_subida(ruta)?;
            if uid == 0 {
                return Err(Fallo::ausente("no se puede saber si es el mismo aparato que antes de dormir"));
            }
            let ahora = if usb4 {
                let mut v = [0; 2];
                self.leer_enr(e, enr::CS_7, &mut v)?;
                u64::from(v[1]) << 32 | u64::from(v[0])
            } else {
                self.drom_uid(e)?
            };
            if ahora != uid {
                return Err(Fallo::ausente(&format!("cambió de aparato mientras dormía ({:016x} por {:016x})", ahora, uid)));
            }
        }
        self.configurar_enrutador(e)?;
        self.quien_desperto(e);
        self.poner_despertar(e, Despertar::default())?;
        self.iniciar_tmu(e)?;
        for a in self.topo.puertos_de(e, tipo::CARRIL) {
            let x = self.topo.ad(a);
            let hijo = if self.topo.con_remoto(a) { x.remoto.map(|r| r.e) } else { None };
            if hijo.is_none() && x.cap_usb4 == 0 && (!self.topo.es_subida(a) || x.equipo.is_some()) {
                if let Err(f) = self.lc_iniciar_carril(a) {
                    self.anotar(format!("al iniciar el carril {}: {}", a.p, f));
                }
            }
            if hijo.is_none() && x.equipo.is_none() {
                continue;
            }
            let sigue = self.esperar_enlace(a, true).unwrap_or(false);
            if sigue {
                let r = self.abrir_puerto(a);
                self.seguir("al abrir un puerto después de dormir", r);
            }
            if let Some(h) = hijo {
                if !sigue {
                    self.marcar_ido(h);
                } else if let Err(f) = self.despertar_rama(h) {
                    self.anotar(format!("el enrutador {} no volvió de dormir: {}", h, f));
                    self.marcar_ido(h);
                }
            } else if !sigue {
                if let Some(q) = x.equipo.and_then(|q| self.equipos.get_mut(&q)) {
                    q.ido = true;
                }
            }
        }
        Ok(())
    }

    // --- PCIe L1 de Titan Ridge ---

    /// Permite L1 en los puentes de un Titan Ridge conectado al equipo: vienen
    /// sin él, y sin él el procesador no baja de estado.
    pub(crate) fn pcie_l1(&mut self, e: u32) -> Result<(), Fallo> {
        let x = self.topo.enr(e)?;
        if x.profundidad != 1 || x.modelo != Modelo::TitanRidge {
            return Ok(());
        }
        let cap = x.cap_eventos;
        self.puente_escribir(e, cap, 5, 0x143, 0x0C78_06B1)?;
        self.puente_escribir(e, cap, 0, 0x143, 0x0C58_06B1)
    }

    fn puente_escribir(&mut self, e: u32, cap: u32, puente: u32, registro: u32, valor: u32) -> Result<(), Fallo> {
        const PEDIR: u32 = 1 << 30;
        self.escribir_enr(e, cap + eventos::PCIE_DATO, &[valor])?;
        let orden = registro & 0x3FF | 1 << (10 + puente) | 1 << 21 | 2 << 22 | PEDIR;
        self.escribir_enr(e, cap + eventos::PCIE_ORDEN, &[orden])?;
        let v = self.esperar_enr(e, "el puente PCIe del enrutador", cap + eventos::PCIE_ORDEN, PEDIR, 0, 100)?;
        if v >> 31 != 0 { Err(Fallo::plazo("el puente PCIe del enrutador")) } else { Ok(()) }
    }

    /// Para mostrar: cómo es el enlace por el que sube un enrutador.
    pub(crate) fn describir_enlace(x: &Enrutador) -> alloc::string::String {
        format!("{} Gbit/s por carril, {}", x.velocidad, ancho::nombre(x.ancho))
    }
}
