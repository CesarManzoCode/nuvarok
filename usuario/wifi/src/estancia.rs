//! Lo que pasa con una conexión en marcha: sus balizas, el ahorro de energía, las
//! consultas del punto y el cambio a otro mejor.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::Causa;
use controlador::familias::wifi::{Ahorro, Canal, Despertar, Mac, Trama, cambio, descarga, sabe};
use wifi_80211::accion::{self, Accion, transicion};
use wifi_80211::ahorro::{acuerdo, leer_tim, orden_twt, pide_twt, poner_twt, responde_twt};
use wifi_80211::asociar::{motivo, motivo_de, texto_motivo};
use wifi_80211::capacidades::aplicar_modo;
use wifi_80211::elementos::{elemento, elemento_extendido, ext, id as elem};
use wifi_80211::red::{Red, calidad};
use wifi_80211::trama::{Cabecera, es_grupo, gestion, nula};
use wifi_80211::{region, wmm};
use wifi_seguridad::azar;
use wifi_seguridad::proteccion::LlaveGestion;

use crate::buscar::Motivo;
use crate::conexion::{Anterior, Culpa, Meta, Paso};
use crate::protocolo::{Estado, Fase, aviso};
use crate::radio::{ESTACION, MS, Radio, SEGUNDO};

/// Con menos señal que esta se busca un punto mejor.
const FLOJA: i8 = -70;
/// Cuánto mejor se tiene que oír otro para cambiarse.
const MEJORA: i8 = 8;
/// Entre dos búsquedas de un punto mejor.
const ENTRE_MUDANZAS: i64 = 30 * SEGUNDO;

impl Radio {
    pub fn ya_conectada(&mut self, k: usize, ahora: i64) {
        let nivel = self.guardadas.borrow().ahorro;
        let velocidad = self.velocidad(k);
        let Some(u) = &mut self.union else { return };
        u.paso = Paso::Conectada;
        u.plazo = 0;
        u.desde = ahora;
        u.oida = ahora;
        u.proxima_mudanza = ahora + 5 * SEGUNDO;
        let (id, bssid) = (u.id, u.bssid());
        let texto = format!("conectada a «{}» por {}, {}", String::from_utf8_lossy(&u.ssid), red::cliente::texto_mac(&bssid), u.enlaces[0].canal.texto());
        self.vedados.retain(|v| v.0 != bssid);
        self.fallo.clear();
        self.espera_busqueda = 0;
        self.anotar(texto);
        // El mismo enlace, si solo se cambió de punto: `red` conserva su dirección.
        self.bocas[0].poner_enlace(true, velocidad);
        self.poner_ahorro(nivel, ahora);
        let r = {
            let mut g = self.guardadas.borrow_mut();
            match g.de_mut(id) {
                Some(x) => {
                    x.fallo.clear();
                    x.ultima = nv::tiempo::pared().max(0) as u64;
                    g.escribir()
                }
                None => Ok(()),
            }
        };
        if let Err(e) = r {
            self.quejarse("guardar la fecha de la conexión", e);
        }
        self.calidad_avisada = u32::from(calidad(self.otras[k].senal));
        self.avisar(aviso::ESTADO, 3);
    }

    // --- Ahorro -------------------------------------------------------------------------------------------

    /// 0 apagado, 1 normal, 2 el máximo.
    pub fn poner_ahorro(&mut self, nivel: u32, ahora: i64) {
        let uapsd = self.union.as_ref().and_then(|u| self.indice_de(u.estacion)).map_or(0, |k| self.otras[k].e.uapsd);
        let como = Ahorro { activo: nivel > 0, dormir_dtims: if nivel > 1 { 3 } else { 1 }, espera_ms: if nivel > 1 { 50 } else { 200 }, uapsd };
        if !self.union.as_ref().is_some_and(|u| u.conectada()) {
            return;
        }
        if let Err(f) = self.chip.ahorro(ESTACION, &como)
            && f.causa != Causa::NoSoportado
        {
            self.quejarse("poner el ahorro de energía", f);
        }
        if !self.hace(descarga::AHORRO) {
            let que = self.union.as_mut().and_then(|u| u.siesta.configurar(como, ahora));
            self.hacer_siesta(que);
        }
        self.acordar_twt(nivel > 1);
    }

    /// Acuerda con el punto cuándo despertar (TWT), o quita el acuerdo.
    fn acordar_twt(&mut self, si: bool) {
        if !self.sabe(sabe::TWT) {
            return;
        }
        let Some(u) = &self.union else { return };
        let Some(k) = self.indice_de(u.estacion) else { return };
        let e = &u.enlaces[0];
        let admite = elemento_extendido(&e.red.elementos, ext::HE).is_some_and(responde_twt) && e.propias.he.as_deref().is_some_and(pide_twt);
        if !admite {
            return;
        }
        let id = self.otras[k].e.id;
        // Cada diez balizas, despierto 8 ms.
        let que = acuerdo(0, 1_024_000, 8192);
        if self.hace(descarga::TWT) {
            if let Err(f) = self.chip.twt(id, 0, si.then_some(&que)) {
                self.quejarse("acordar cuándo despertar", f);
            }
        } else if si {
            let d = self.dialogo();
            self.mandar_accion(k, &poner_twt(d, true, orden_twt::SUGIERE, &que));
        } else {
            let _ = self.chip.twt(id, 0, None);
            self.mandar_accion(k, &wifi_80211::ahorro::quitar_twt(0));
        }
    }

    /// Deja al chip listo para despertar al equipo, si sabe.
    pub fn preparar_despertar(&mut self) -> bool {
        if !self.sabe(sabe::DESPERTAR) {
            return false;
        }
        let Some(u) = self.union.as_ref().filter(|u| u.conectada()) else { return false };
        let que = Despertar { magico: true, desconexion: true, cuatro_vias: true, patrones: Vec::new(), grupo: u.sup.as_ref().and_then(|s| s.para_dormir()) };
        match self.chip.despertar_con(&que) {
            Ok(()) => true,
            Err(f) => {
                self.quejarse("preparar el despertar por la red", f);
                false
            }
        }
    }

    // --- El tiempo ------------------------------------------------------------------------------------------

    pub fn revisar_estancia(&mut self, ahora: i64) {
        let ahorra = !self.hace(descarga::AHORRO);
        let vigila = self.hace(descarga::VIGILA_BALIZAS);
        let buscando = self.busqueda.is_some();
        let Some(u) = &mut self.union else { return };
        if ahorra && !buscando && ahora >= u.proxima_siesta {
            let que = u.siesta.revisar(ahora);
            // Dormida no hay nada que mirar: la despierta el tráfico o una baliza.
            u.proxima_siesta = ahora + if u.siesta.duerme() { SEGUNDO } else { 100 * MS };
            self.hacer_siesta(que);
        }
        let Some(u) = &mut self.union else { return };
        if let Some((c, cuando)) = &u.corte
            && ahora >= *cuando
        {
            let canal = c.canal;
            u.corte = None;
            return self.seguir_al_punto(canal, ahora);
        }
        if let Some((n, veces)) = u.consulta
            && u.plazo != 0
            && ahora >= u.plazo
        {
            if veces >= 5 {
                u.consulta = None;
                return self.perder("el punto olvidó esta conexión y no contesta la consulta", ahora);
            }
            u.consulta = Some((n, veces + 1));
            u.plazo = ahora + 200 * MS;
            self.mandar_consulta(n);
        }
        let Some(u) = &mut self.union else { return };
        if u.consulta.is_none() {
            u.plazo = u.corte.map_or(0, |c| c.1);
        }
        if !vigila && !buscando {
            let callado = ahora - u.oida;
            let baliza = i64::from(u.enlaces[0].red.intervalo.max(20)) * 1_024_000;
            // Tras siete balizas perdidas se le pregunta, y a la tercera se deja.
            let espera = (7 * baliza).max(SEGUNDO) + i64::from(u.sondas) * 500 * MS;
            if callado > espera {
                if u.sondas >= 3 {
                    return self.perder("el punto dejó de oírse", ahora);
                }
                u.sondas += 1;
                self.preguntar_si_sigue();
            }
        }
        self.vigilar_senal(ahora);
    }

    /// Una nula: si el punto la acusa, sigue ahí.
    fn preguntar_si_sigue(&mut self) {
        let Some(u) = &self.union else { return };
        let t = nula(&u.bssid(), &u.enlaces[0].propia, false, None);
        let k = self.indice_de(u.estacion);
        self.mandar_gestion(ESTACION, t, k, None);
    }

    pub fn sin_balizas(&mut self, ahora: i64) {
        if self.union.as_ref().is_some_and(|u| u.conectada()) {
            self.perder("el punto dejó de oírse", ahora);
        } else if self.union.is_some() {
            self.fallar("el punto dejó de oírse", Culpa::Punto, ahora);
        }
    }

    /// Avisa los cambios de señal y busca otro punto si se oye mal.
    fn vigilar_senal(&mut self, ahora: i64) {
        let Some(k) = self.union.as_ref().and_then(|u| self.indice_de(u.estacion)) else { return };
        let senal = self.otras[k].senal;
        let c = u32::from(calidad(senal));
        if senal != 0 && c.abs_diff(self.calidad_avisada) >= 5 {
            self.calidad_avisada = c;
            self.avisar(aviso::SENAL, c);
        }
        let v = self.velocidad(k);
        let puesta = self.bocas[0].enlace.1;
        if v.abs_diff(puesta) > puesta / 4 {
            self.bocas[0].poner_enlace(true, v);
        }
        let Some(u) = &mut self.union else { return };
        if self.caps.descarga & descarga::ITINERANCIA != 0 || u.perfil.bssid.is_some() || senal == 0 || senal >= FLOJA || ahora < u.proxima_mudanza {
            return;
        }
        u.proxima_mudanza = ahora + ENTRE_MUDANZAS;
        let pide_vecinos = u.vecinos.is_empty() && u.enlaces[0].red.vecinos_k();
        let vecinos = Some(u.vecinos.clone()).filter(|v| !v.is_empty());
        let ssid = u.ssid.clone();
        if pide_vecinos {
            // Lo que conteste sirve para la siguiente: solo se recorren sus canales.
            let d = self.dialogo();
            self.mandar_accion(k, &accion::pedir_vecinos(d, &ssid));
        }
        let _ = self.buscar(Motivo::Mudanza, vecinos, ahora);
    }

    // --- Cambiarse de punto -----------------------------------------------------------------------------------

    /// Terminó una búsqueda estando conectada: si hay uno claramente mejor, allá.
    pub fn valorar_mudanza(&mut self, ahora: i64) {
        let Some(u) = &self.union else { return };
        if self.hace(descarga::ITINERANCIA) || u.perfil.bssid.is_some() {
            return;
        }
        let actual = u.bssid();
        let Some(senal) = self.indice_de(u.estacion).map(|k| self.otras[k].senal).filter(|s| *s != 0 && *s < FLOJA) else { return };
        let mejor = self
            .candidatos(&u.perfil, ahora)
            .into_iter()
            .map(|c| c.1)
            .filter(|b| *b != actual && !u.enlaces.iter().any(|e| e.red.bssid == *b))
            .find(|b| self.tabla.de(b).is_some_and(|r| r.senal >= senal.saturating_add(MEJORA)));
        if let Some(b) = mejor {
            self.mudarse(b, "se oye mejor", ahora);
        }
    }

    /// Pasa a otro punto de la misma red sin que `red` pierda la interfaz.
    pub fn mudarse(&mut self, bssid: Mac, porque: &str, ahora: i64) {
        self.anotar(format!("cambiando al punto {}: {}", red::cliente::texto_mac(&bssid), porque));
        let Some(mut u) = self.desarmar(None) else { return };
        let anterior = Anterior {
            punto: u.bssid(),
            jerarquia: u.jerarquia.take(),
            pmk: if u.pmk.is_empty() { u.pmk_anterior.clone() } else { u.pmk.clone() },
            itinerancias: u.itinerancias + 1,
        };
        // El nuevo lleva FT solo si es del mismo dominio.
        let mismo = self.tabla.de(&bssid).and_then(|r| r.movilidad()).map(|m| m.0) == u.enlaces[0].red.movilidad().map(|m| m.0);
        let anterior = Anterior { jerarquia: anterior.jerarquia.filter(|_| mismo), ..anterior };
        if let Err(e) = self.empezar(u.perfil.clone(), u.id, bssid, Some(anterior), ahora) {
            self.fallar(&e, Culpa::Punto, ahora);
        }
    }

    /// El punto se cambió de canal: se le sigue.
    fn seguir_al_punto(&mut self, canal: Canal, ahora: i64) {
        if !region::admite(&self.region, &canal, false) {
            return self.perder(&format!("el punto se fue al {}, que la región no deja usar", canal.texto()), ahora);
        }
        let Some(u) = &mut self.union else { return };
        let maximo = u.enlaces[0].propias.ancho(canal.banda);
        let Some(nuevo) = wifi_80211::canales::mas_ancho(&canal, maximo, |c| region::admite(&self.region, c, false)) else {
            return self.perder("no se puede usar el canal nuevo del punto", ahora);
        };
        let contexto = u.enlaces[0].contexto;
        u.enlaces[0].canal = nuevo;
        u.enlaces[0].red.canal = canal;
        u.oida = ahora;
        self.anotar(format!("el punto se cambió al {}", nuevo.texto()));
        if let Err(f) = self.chip.poner_contexto(contexto, &nuevo) {
            return self.perder(&format!("seguir al punto al {}: {}", nuevo.texto(), f), ahora);
        }
        self.reconfigurar(cambio::HT | cambio::HE | cambio::EHT | cambio::POTENCIA);
        self.avisar(aviso::ESTADO, 3);
    }

    /// Vuelve a dar al chip el enlace principal con lo que dicen ahora sus balizas.
    fn reconfigurar(&mut self, cambios: u32) {
        let Some(e) = self.union.as_ref().map(|u| u.enlace(0, &self.region)) else { return };
        if let Err(t) = self.configurar_enlace(ESTACION, &e, cambios) {
            self.quejarse("seguir los cambios de la red", t);
        }
    }

    // --- Balizas ----------------------------------------------------------------------------------------------

    pub fn baliza(&mut self, k: Option<usize>, t: Trama, c: &Cabecera, ahora: i64) {
        let Some(bssid) = self.tabla.oir(&t, ahora) else { return };
        let suyo = self.union.as_ref().and_then(|u| u.enlaces.iter().position(|e| e.red.bssid == bssid || e.red.transmisor.is_some_and(|x| x.0 == bssid)));
        let Some(n) = suyo else { return };
        if let Some(k) = k
            && t.senal != 0
        {
            // La señal de las balizas dice cómo se oye al punto aunque no haya datos.
            self.otras[k].senal = if self.otras[k].senal == 0 { t.senal } else { ((i32::from(self.otras[k].senal) * 3 + i32::from(t.senal)) / 4) as i8 };
        }
        if c.subtipo != gestion::BALIZA {
            return;
        }
        // Con las balizas protegidas, una sin firma buena no cambia nada.
        let mut datos = t.datos;
        let enlace = self.union.as_ref().map_or(0, |u| u.enlaces[n].id);
        let g = self.grupo(ESTACION, enlace);
        if g.integridad[2..].iter().any(Option::is_some) {
            let l = LlaveGestion::indice_de(&datos).filter(|i| matches!(i, 6 | 7)).and_then(|i| g.de_integridad(i));
            if !l.is_some_and(|l| l.comprobar(&mut datos).is_ok()) {
                return;
            }
        }
        let Some(cuerpo) = datos.get(c.largo + 12..) else { return };
        let nueva = self.union.as_ref().and_then(|u| self.tabla.de(&u.enlaces[n].red.bssid)).cloned();
        let Some(u) = &mut self.union else { return };
        u.oida = ahora;
        u.sondas = 0;
        if let Some(mut r) = nueva {
            let vieja = &u.enlaces[n].red;
            // El canal en uso se cambia solo cuando toca, no porque lo diga una baliza.
            r.canal = vieja.canal;
            if r.oculta() {
                r.ssid = vieja.ssid.clone();
            }
            // El saludo de claves compara contra los elementos con que se entró.
            r.seguridad = vieja.seguridad.clone();
            u.enlaces[n].red = r;
        }
        if !u.conectada() {
            return;
        }
        if n != 0 {
            return;
        }
        let tim = elemento(cuerpo, elem::TIM).and_then(|e| leer_tim(e, u.aid));
        let que = tim.and_then(|t| u.siesta.baliza(&t));
        let mut cambios = 0;
        if let Some(w) = wmm::leer(cuerpo).filter(|w| u.wmm.is_some_and(|v| v != *w)) {
            u.wmm = Some(w);
            cambios |= cambio::EDCA;
        }
        let corte = accion::CambioCanal::leer(cuerpo, &u.enlaces[0].canal);
        let huella = (elemento(cuerpo, elem::ERP).and_then(|e| e.first().copied()), elemento(cuerpo, elem::OPERACION_HT).and_then(|e| e.get(2).copied()));
        if huella != u.proteccion {
            u.proteccion = huella;
            cambios |= cambio::ERP | cambio::HT;
        }
        self.hacer_siesta(que);
        if cambios != 0 {
            self.reconfigurar(cambios);
        }
        if let Some(x) = corte {
            self.anunciado(x, ahora);
        }
    }

    /// El punto anunció que se cambia de canal.
    fn anunciado(&mut self, x: accion::CambioCanal, ahora: i64) {
        let Some(u) = &mut self.union else { return };
        if u.corte.is_some_and(|c| c.0.canal == x.canal) || x.canal == u.enlaces[0].red.canal {
            return;
        }
        let espera = i64::from(x.cuenta) * i64::from(u.enlaces[0].red.intervalo) * 1_024_000;
        u.corte = Some((x, ahora + espera));
        u.plazo = ahora + espera;
        let enlace = u.enlaces[0].id;
        self.anotar(format!("el punto anuncia que se cambia al {} en {} balizas", x.canal.texto(), x.cuenta));
        if self.sabe(sabe::CAMBIO_CANAL)
            && let Err(f) = self.chip.cambiar_canal(ESTACION, enlace, &x.canal, x.cuenta, x.callar)
        {
            self.quejarse("preparar el cambio de canal del punto", f);
        }
    }

    // --- Gestión ------------------------------------------------------------------------------------------------

    pub fn gestion_del_punto(&mut self, k: Option<usize>, c: &Cabecera, cuerpo: &[u8], probada: bool, ahora: i64) {
        let Some(u) = &self.union else { return };
        if !u.enlaces.iter().any(|e| e.red.bssid == c.a2) && u.mld != Some(c.a2) {
            return;
        }
        let exige = u.seg.gestion_protegida && k.is_some_and(|k| self.otras[k].clave.is_some());
        match c.subtipo {
            gestion::AUTENTICACION => self.respuesta_auth(cuerpo, ahora),
            gestion::RESPUESTA_ASOCIACION | gestion::RESPUESTA_REASOCIACION => self.respuesta_asociacion(cuerpo, ahora),
            gestion::DESAUTENTICACION | gestion::DISOCIACION => {
                let m = motivo_de(cuerpo);
                if exige && !probada {
                    // Sin firma pudo mandarla cualquiera. Si el punto se reinició, la
                    // consulta queda sin contestar y se nota.
                    if matches!(m, motivo::SIN_AUTENTICAR | motivo::SIN_ASOCIAR) && !es_grupo(&c.a1) {
                        self.consultar(ahora);
                    }
                    return;
                }
                let texto = format!("el punto cerró la conexión: {}", texto_motivo(m));
                if u.conectada() {
                    self.perder(&texto, ahora);
                } else {
                    // El que cierra a mitad del saludo suele estar diciendo que la
                    // contraseña no es.
                    let saludo = u.paso == Paso::Claves && matches!(m, motivo::AUTENTICACION | motivo::CUATRO_VIAS | motivo::MIC);
                    self.fallar(&texto, if saludo { Culpa::Sospecha } else { Culpa::Punto }, ahora);
                }
            }
            gestion::ACCION | gestion::ACCION_SIN_ACUSE => {
                let Some(k) = k else { return };
                if exige && !probada && cuerpo.first().is_none_or(|b| !accion::sin_proteccion(*b)) {
                    return;
                }
                if let Some(a) = accion::leer(cuerpo, &u.enlaces[0].canal) {
                    self.accion_del_punto(k, a, ahora);
                }
            }
            _ => {}
        }
    }

    /// Pregunta al punto si todavía conoce esta conexión (SA Query).
    fn consultar(&mut self, ahora: i64) {
        let Some(u) = &mut self.union else { return };
        if u.consulta.is_some() || !u.conectada() {
            return;
        }
        let Some(n) = azar::<2>() else { return };
        u.consulta = Some((n, 1));
        u.plazo = ahora + 200 * MS;
        self.mandar_consulta(n);
    }

    fn mandar_consulta(&mut self, n: [u8; 2]) {
        if let Some(k) = self.union.as_ref().and_then(|u| self.indice_de(u.estacion)) {
            self.mandar_accion(k, &accion::consulta(true, n));
        }
    }

    fn accion_del_punto(&mut self, k: usize, a: Accion, ahora: i64) {
        if self.accion_de_bloque(k, &a, ahora) {
            return;
        }
        match a {
            Accion::PideConsulta { id } => {
                self.mandar_accion(k, &accion::consulta(false, id));
            }
            Accion::ContestaConsulta { id } => {
                if let Some(u) = &mut self.union
                    && u.consulta.is_some_and(|c| c.0 == id)
                {
                    u.consulta = None;
                    u.plazo = u.corte.map_or(0, |c| c.1);
                }
            }
            Accion::PideMedidas { dialogo, peticiones } => {
                for p in peticiones {
                    let t = match (p.tipo == accion::MEDIR_BALIZAS).then(|| accion::leer_peticion_balizas(&p.cuerpo)).flatten() {
                        Some(b) => {
                            let nadie = b.bssid == wifi_80211::trama::DIFUSION;
                            let oidas: Vec<&Red> = self
                                .tabla
                                .redes
                                .iter()
                                .filter(|r| nadie || r.bssid == b.bssid)
                                .filter(|r| b.ssid.as_ref().is_none_or(|s| *s == r.ssid))
                                .filter(|r| matches!(b.canal, 0 | 255) || r.canal.numero() == b.canal)
                                .take(8)
                                .collect();
                            accion::informar_balizas(dialogo, p.ficha, b.detalle, b.duracion, &oidas)
                        }
                        None => accion::negar_medida(dialogo, p.ficha, p.tipo),
                    };
                    self.mandar_accion(k, &t);
                }
            }
            Accion::PideEnlace { dialogo, .. } => {
                let potencia = self.union.as_ref().map_or(0, |u| region::potencia(&self.region, &u.enlaces[0].canal));
                let t = accion::informar_enlace(dialogo, potencia, self.otras[k].senal, self.otras[k].ruido);
                self.mandar_accion(k, &t);
            }
            Accion::Vecinos { lista, .. } => {
                if let Some(u) = &mut self.union {
                    u.vecinos = lista.iter().map(|v| v.mhz).filter(|m| *m != 0).collect();
                    u.vecinos.sort_unstable();
                    u.vecinos.dedup();
                }
            }
            Accion::PideTransicion { dialogo, modo, plazo, lista } => self.me_mandan_a_otro(k, dialogo, modo, plazo, &lista, ahora),
            Accion::CambiaCanal(x) => self.anunciado(x, ahora),
            Accion::ModoOperacion(modo) => {
                let o = &mut self.otras[k];
                if let Some(e) = o.e.enlaces.first_mut() {
                    aplicar_modo(e, modo);
                }
                self.volver_a_decir(k);
            }
            Accion::AnchoHt(cuarenta) => {
                if !cuarenta && let Some(e) = self.otras[k].e.enlaces.first_mut() {
                    e.ancho = controlador::familias::wifi::Ancho::M20;
                }
                self.volver_a_decir(k);
            }
            Accion::AhorroAntenas(modo) => {
                if modo & 1 != 0 && let Some(e) = self.otras[k].e.enlaces.first_mut() {
                    // Estático (bit 1 en cero): solo un flujo. Dinámico: el chip abre con RTS.
                    if modo & 2 == 0 {
                        e.flujos = 1;
                    }
                }
                self.volver_a_decir(k);
            }
            Accion::PoneTwt { orden, acuerdo, .. } => {
                let id = self.otras[k].e.id;
                if orden == orden_twt::ACEPTA {
                    if let Err(f) = self.chip.twt(id, acuerdo.flujo, Some(&acuerdo)) {
                        self.quejarse("poner el acuerdo para despertar", f);
                        self.mandar_accion(k, &wifi_80211::ahorro::quitar_twt(acuerdo.flujo));
                    }
                } else {
                    self.anotar(String::from("el punto no aceptó acordar cuándo despertar"));
                }
            }
            Accion::QuitaTwt { flujo, todos } => {
                let id = self.otras[k].e.id;
                for f in 0..8 {
                    if todos || f == flujo {
                        let _ = self.chip.twt(id, f, None);
                    }
                }
            }
            _ => {}
        }
    }

    /// Cambió lo que sabe hacer una estación: se le vuelve a decir al chip.
    pub fn volver_a_decir(&mut self, k: usize) {
        let estado = self.otras[k].estado;
        if let Err(e) = self.estado_de(k, estado) {
            self.quejarse("actualizar una estación", e);
        }
        if self.otras[k].control.is_some() {
            let senal = self.otras[k].senal;
            self.otras[k].control = self.otras[k].e.enlaces.first().map(|e| wifi_80211::tasa::Control::nuevo(e, senal));
        }
    }

    /// El punto pide irse a otro (802.11v).
    fn me_mandan_a_otro(&mut self, k: usize, dialogo: u8, modo: u8, plazo: u16, lista: &[accion::Vecino], ahora: i64) {
        let Some(u) = &self.union else { return };
        let actual = u.bssid();
        let obliga = modo & (transicion::SE_DESCONECTA | transicion::SE_APAGA | transicion::DEJA_LA_RED) != 0;
        let mut candidatos: Vec<(u32, Mac)> = self
            .candidatos(&u.perfil, ahora)
            .into_iter()
            .filter(|c| c.1 != actual)
            .filter_map(|c| {
                if lista.is_empty() {
                    return Some(c);
                }
                let v = lista.iter().find(|v| v.bssid == c.1)?;
                // Lo que prefiere el punto pesa más que lo que parece de aquí.
                (v.preferencia != Some(0)).then(|| (u32::from(v.preferencia.unwrap_or(128)) << 16 | c.0.min(0xffff), c.1))
            })
            .collect();
        candidatos.sort_by(|a, b| b.0.cmp(&a.0));
        // Uno que casi no se oye no sirve, salvo que aquí ya no se pueda seguir.
        let bueno = candidatos.iter().find(|c| self.tabla.de(&c.1).is_some_and(|r| obliga || r.senal > FLOJA - 5)).map(|c| c.1);
        let estado = match (bueno, obliga) {
            (Some(_), _) => transicion::ACEPTA,
            (None, true) => transicion::SIN_CANDIDATOS,
            (None, false) => transicion::RECHAZA,
        };
        self.mandar_accion(k, &accion::contestar_transicion(dialogo, estado, bueno.as_ref()));
        match bueno {
            Some(b) => self.mudarse(b, "lo pidió el punto", ahora),
            None if obliga => {
                self.anotar(format!("el punto cerrará la conexión en {} balizas y no se oye otro de la red: se busca", plazo));
                let _ = self.buscar(Motivo::Mudanza, None, ahora);
            }
            None => {}
        }
    }

    // --- Decir ----------------------------------------------------------------------------------------------------

    pub fn estado(&self, ahora: i64) -> Estado {
        let mut e = Estado { fallo: self.fallo.clone(), interfaz: self.bocas[0].id(), ..Estado::default() };
        e.punto = self.estado_punto();
        if !self.encendida {
            e.fase = Fase::Apagada;
            return e;
        }
        let Some(u) = &self.union else {
            e.fase = if self.busqueda.is_some() && self.meta != Meta::Nada { Fase::Buscando } else { Fase::Desconectada };
            return e;
        };
        e.fase = match u.paso {
            Paso::Canal | Paso::Autenticando => Fase::Autenticando,
            Paso::Asociando | Paso::Esperando | Paso::Firmware => Fase::Asociando,
            Paso::Claves => Fase::Claves,
            Paso::Conectada => Fase::Conectada,
        };
        let r = &u.enlaces[0].red;
        e.ssid = u.perfil.ssid.clone();
        e.bssid = r.bssid;
        e.mhz = u32::from(u.enlaces[0].canal.primario);
        e.ancho = u32::from(u.enlaces[0].canal.ancho.mhz());
        e.seguridad = String::from(r.seguridad.texto());
        e.generacion = crate::vista::generacion(&r.elementos, u.enlaces[0].propias.he.is_some(), u.enlaces[0].propias.eht.is_some());
        e.enlaces = u.enlaces.len() as u32;
        if u.conectada() {
            e.desde_s = ((ahora - u.desde).max(0) / SEGUNDO) as u64;
        }
        if let Some(k) = self.indice_de(u.estacion) {
            let o = &self.otras[k];
            e.senal = i32::from(o.senal);
            e.ruido = i32::from(o.ruido);
            e.calidad = u32::from(if o.senal == 0 { 0 } else { calidad(o.senal) });
            e.tasa_envio = o.control.as_ref().and_then(|c| c.actual()).or(o.tasa_tx).map_or(0, |t| t.x100k());
            e.tasa_recepcion = o.tasa_rx.map_or(0, |t| t.x100k());
        }
        e
    }
}
