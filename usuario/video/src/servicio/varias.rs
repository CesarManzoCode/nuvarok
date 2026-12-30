//! Varias pantallas y varias gráficas: el cambio atómico, lo que quedó puesto
//! en cada pantalla para poder reponerlo, los monitores que van y vienen, la
//! memoria que pasa de una gráfica a otra y lo que se le pregunta a cada una.
//!
//! Lo puesto se guarda como un solo `CambioPantalla` completo por pantalla:
//! reponerla es volver a aplicarlo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::{
    CambioPantalla, Capacidades, ClasePlano, Cuando, Encender, EstadoPlano, Formato, Forma, Giro, Modo, Motor, PedidoImportar,
    Perfil, Senal, TipoConector,
};
use nv::{Error, Memoria};

use super::Servicio;
use super::peticiones::Fallo;
use super::salida::{mismo_modo, tipo_red};
use crate::edid::Edid;
use crate::protocolo::cambio_red::EnGrafica;
use crate::protocolo::varias::{GraficaRed, HEREDADA, MedidaRed, PantallaRed, cuando, es, medida, perfil, puede};
use crate::protocolo::{ModoRed, evento, formato, motor, tipo_conector};

/// Lo que quedó en una pantalla, con los números de búfer del módulo.
#[derive(Default)]
pub struct Puesta {
    cambio: CambioPantalla,
    /// La dueña quiere `evento::CUADRO`.
    cuadros: bool,
}

/// Suma a lo que había lo que cambia.
fn fundir(base: &mut CambioPantalla, c: &CambioPantalla) {
    if c.senal.is_some() {
        base.senal = c.senal.clone();
    }
    for p in &c.planos {
        base.planos.retain(|x| x.plano != p.plano);
        if p.estado.is_some() {
            base.planos.push(p.clone());
        }
    }
    if c.cursor.is_some() {
        base.cursor = c.cursor;
    }
    if c.gama.is_some() {
        base.gama = c.gama.clone();
    }
    if c.matriz.is_some() {
        base.matriz = c.matriz;
    }
    if c.variable.is_some() {
        base.variable = c.variable;
    }
}

fn primario(c: &CambioPantalla) -> Option<&EstadoPlano> {
    c.planos.iter().find(|p| p.plano == ClasePlano::Primario).and_then(|p| p.estado.as_ref())
}

/// Que no se le pida a un módulo lo que no anunció.
fn exigir_capacidad(c: &CambioPantalla, puede: &Capacidades) -> Result<(), Fallo> {
    let falta = |que: &str| Err(Fallo::nuevo(Error::NoSoportado, format!("conector {}: esta gráfica no tiene {}", c.conector, que)));
    for p in &c.planos {
        if let ClasePlano::Superpuesto(n) = p.plano
            && u32::from(n) >= puede.superpuestos
        {
            return falta(&format!("el plano superpuesto {} (tiene {})", n, puede.superpuestos));
        }
    }
    if matches!(c.cursor, Some(Some(_))) && puede.cursor.is_none() {
        return falta("puntero propio");
    }
    if let Some(Some(g)) = &c.gama {
        if puede.gama == 0 {
            return falta("tabla de gama");
        }
        let n = g.rojo.len();
        if n < 2 || g.verde.len() != n || g.azul.len() != n {
            return Err(Fallo::argumento(format!("conector {}: las tres curvas de gama miden lo mismo, y al menos 2", c.conector)));
        }
    }
    if matches!(c.matriz, Some(Some(_))) && !puede.matriz {
        return falta("matriz de color");
    }
    if c.variable == Some(true) && !puede.variable {
        return falta("frecuencia variable");
    }
    if let Some(Senal::Encender(e)) = &c.senal {
        if e.hdr.is_some() && !puede.hdr {
            return falta("HDR");
        }
        if e.bits > puede.bits.max(8) {
            return falta(&format!("{} bits por color (llega a {})", e.bits, puede.bits));
        }
    }
    Ok(())
}

impl Servicio {
    // --- Con qué gráfica -----------------------------------------------------------------

    /// La gráfica con la que trabaja una conexión.
    pub fn grafica_de(&self, clave: u64) -> u32 {
        let elegida = self.conexiones.iter().find(|c| c.clave == clave).and_then(|c| c.grafica);
        elegida.or_else(|| self.id_principal()).unwrap_or(HEREDADA)
    }

    /// La que nombra una petición: su número más 1, o 0 para la de la conexión.
    pub fn grafica_pedida(&self, clave: u64, mas_uno: u32) -> u32 {
        match mas_uno.checked_sub(1) {
            Some(id) => id,
            None => self.grafica_de(clave),
        }
    }

    pub fn trabajar_en(&mut self, clave: u64, id: u32) -> Result<(), Fallo> {
        self.controlador_de(id)?;
        let principal = self.es_principal(id);
        let Some(c) = self.conexiones.iter_mut().find(|c| c.clave == clave) else { return Ok(()) };
        if c.dibujo.is_some_and(|d| d.0 != id) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                String::from("la conexión tiene su espacio en otra gráfica: primero CERRAR_ESPACIO"),
            ));
        }
        c.grafica = (!principal).then_some(id);
        Ok(())
    }

    /// El búfer de una superficie de la conexión que tiene que ser de esa gráfica.
    pub fn superficie_en(&self, clave: u64, id: u32, grafica: u32) -> Result<u32, Fallo> {
        let s = self.superficie(clave, id)?;
        if s.grafica != grafica {
            return Err(Fallo::argumento(format!(
                "la superficie {} es de la gráfica {} y se usa en la {}: se pasa con IMPORTAR",
                id, s.grafica, grafica
            )));
        }
        Ok(s.bufer)
    }

    /// La superficie propia vista por otra gráfica, sin copiarla.
    pub fn importar(&mut self, clave: u64, id: u32, en: u32) -> Result<(u32, Memoria), Fallo> {
        let s = self.superficie(clave, id)?;
        if s.grafica == en {
            return Err(Fallo::argumento(format!("la superficie {} ya es de la gráfica {}", id, en)));
        }
        let (datos, formato) = (s.datos, s.formato);
        let memoria = match &s.memoria {
            Some(m) => Memoria::desde_manija(m.duplicar_igual().map_err(|e| Fallo::nucleo("ManijaDuplicar de la superficie", e))?),
            None => return Err(Fallo::nuevo(Error::EstadoIncorrecto, format!("de la superficie {} no quedó manija", id))),
        };
        let forma = Forma { ancho: datos.ancho, alto: datos.alto, formato };
        let pedido =
            PedidoImportar { memoria: &memoria, desde: datos.desplazamiento, bytes: datos.bytes, paso: datos.paso, forma };
        let c = self.controlador_de(en)?;
        if !c.capacidades().importa {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la gráfica {} no usa memoria ajena: hay que copiar", en)));
        }
        let creado = c.importar(&pedido)?;
        Ok(self.anotar_superficie(clave, en, datos.bytes, datos.sistema != 0, Some(forma), creado))
    }

    /// Para qué se usa una gráfica, o `None` si para nada.
    pub fn uso_de(&self, id: u32) -> Option<String> {
        let superficies = self.superficies.values().filter(|s| s.grafica == id).count();
        let pantallas = self.puestas.keys().filter(|p| p.0 == id).count();
        let espacios = self.conexiones.iter().filter(|c| c.dibujo.is_some_and(|d| d.0 == id)).count();
        (superficies + pantallas + espacios != 0)
            .then(|| format!("{} superficies, {} pantallas y {} programas", superficies, pantallas, espacios))
    }

    /// Que ninguna pantalla de `grafica` lea ya lo anterior, ni la use lo mandado
    /// si no es la principal (de esa se encarga `terminar_aceleracion`).
    pub fn terminar_en(&mut self, grafica: u32) -> Result<(), Fallo> {
        let conectores: Vec<u32> = self.puestas.keys().filter(|p| p.0 == grafica).map(|p| p.1).collect();
        let principal = self.es_principal(grafica);
        let Ok(c) = self.controlador_de(grafica) else { return Ok(()) };
        for conector in conectores {
            c.terminar_cambio(conector)?;
        }
        if !principal {
            c.terminar()?;
        }
        Ok(())
    }

    // --- Lo que hay ----------------------------------------------------------------------

    pub fn graficas(&mut self) -> Vec<GraficaRed> {
        let mut ids: Vec<u32> = self.graficas.iter().map(|g| g.id).collect();
        if self.es_principal(HEREDADA) {
            ids.push(HEREDADA);
        }
        ids.into_iter().map(|id| self.describir_grafica(id)).collect()
    }

    fn describir_grafica(&mut self, id: u32) -> GraficaRed {
        let mut r = GraficaRed { id, estado: self.estado_de(id), principal: u32::from(self.es_principal(id)), ..GraficaRed::default() };
        if let Some(g) = self.graficas.iter().find(|g| g.id == id) {
            administrador::fijar_texto(&mut r.aparato, &g.aparato);
            administrador::fijar_texto(&mut r.modulo, &g.candidato.modulo);
        }
        let dormido = self.dormido;
        let Ok(c) = self.controlador_de(id) else { return r };
        administrador::fijar_texto(r.nombre.as_flattened_mut(), &c.grafica());
        if !dormido {
            let m = c.memoria();
            (r.video, r.visible, r.video_libre, r.sistema) = (m.video, m.visible, m.video_libre, m.sistema);
        }
        let k = c.capacidades();
        administrador::fijar_texto(&mut r.arquitectura, &k.arquitectura);
        r.puede = [
            (k.vsync, puede::VSYNC),
            (k.cambio_con_aviso, puede::CON_AVISO),
            (k.inmediato, puede::INMEDIATO),
            (k.matriz, puede::MATRIZ),
            (k.variable, puede::VARIABLE),
            (k.hdr, puede::HDR),
            (k.sonido, puede::SONIDO),
            (k.mst, puede::MST),
            (k.muestra_sistema, puede::MUESTRA_SISTEMA),
            (k.importa, puede::IMPORTA),
            (k.dibuja, puede::DIBUJA),
        ]
        .into_iter()
        .filter(|x| x.0)
        .fold(0u32, |a, x| a | x.1);
        r.pantallas = k.pantallas;
        r.superpuestos = k.superpuestos;
        (r.cursor_ancho, r.cursor_alto) = k.cursor.unwrap_or_default();
        r.lado_maximo = k.lado_maximo;
        r.gama = k.gama;
        r.bits = u32::from(k.bits);
        r.operaciones = k.operaciones;
        r.motores = k.motores.iter().fold(0u32, |a, m| {
            a | 1u32
                << match m {
                    Motor::Graficos => motor::GRAFICOS,
                    Motor::Computo => motor::COMPUTO,
                    Motor::Copias => motor::COPIAS,
                }
        });
        r.formatos = k.formatos.iter().fold(0u32, |a, f: &Formato| a | 1u32 << formato::numero(*f));
        r.codecs = k.codecs.len() as u32;
        r
    }

    /// Los conectores de todas las gráficas en marcha. Una que no conteste no
    /// quita a las demás.
    pub fn pantallas(&mut self) -> Result<Vec<PantallaRed>, Fallo> {
        let mut lista = Vec::new();
        let mut fallo = None;
        for grafica in self.en_marcha() {
            let apagada = self.es_principal(grafica) && self.salida_apagada();
            let Ok(c) = self.controlador_de(grafica) else { continue };
            let conectores = match c.conectores() {
                Ok(l) => l,
                Err(f) => {
                    fallo = Some(f);
                    continue;
                }
            };
            let encendidas = c.encendidas();
            for x in conectores {
                let del_nucleo = self.sigue_el_nucleo(grafica, x.id);
                let modo = encendidas.iter().find(|e| e.conector == x.id).filter(|_| !(del_nucleo && apagada)).map(|e| e.modo);
                let tipo = tipo_red(x.tipo);
                let mut r = PantallaRed {
                    grafica,
                    conector: x.id,
                    tipo,
                    es: [
                        (x.conectado, es::CONECTADA),
                        (modo.is_some(), es::ENCENDIDA),
                        (x.tipo.interno(), es::INTERNA),
                        (x.brillo, es::CON_BRILLO),
                        (del_nucleo, es::DEL_NUCLEO),
                    ]
                    .into_iter()
                    .filter(|b| b.0)
                    .fold(0u32, |a, b| a | b.1),
                    rama_de: x.rama.as_ref().map_or(u32::MAX, |r| r.0),
                    modo: modo.as_ref().map(ModoRed::from).unwrap_or_default(),
                    ..PantallaRed::default()
                };
                let nombre = format!("{}-{}", tipo_conector::nombre(tipo), x.id.saturating_add(1));
                administrador::fijar_texto(&mut r.nombre, &nombre);
                lista.push(r);
            }
        }
        match fallo {
            Some(f) if lista.is_empty() => Err(f.into()),
            _ => Ok(lista),
        }
    }

    pub fn modos_de(&mut self, grafica: u32, conector: u32) -> Result<Vec<Modo>, Fallo> {
        match self.controlador_de(grafica)?.modos(conector)? {
            Some(propios) => Ok(propios),
            None => Ok(Edid::leer(&self.edid_de(grafica, conector)?)?.modos()),
        }
    }

    /// Lo que dice el monitor. Se guarda mientras alguien oiga los cambios de monitor,
    /// que es cuando se revisa si cambió.
    pub fn edid_de(&mut self, grafica: u32, conector: u32) -> Result<Vec<u8>, Fallo> {
        let se_revisa = self.suscritos(evento::PANTALLAS);
        if se_revisa && let Some(e) = self.edids.get(&(grafica, conector)) {
            return Ok(e.clone());
        }
        let e = self.controlador_de(grafica)?.edid(conector)?;
        if se_revisa {
            self.edids.insert((grafica, conector), e.clone());
        }
        Ok(e)
    }

    pub fn medidas(&mut self, id: u32) -> Result<Vec<MedidaRed>, Fallo> {
        let m = self.controlador_de(id)?.medidas();
        let mut lista = Vec::new();
        let mut agregar = |clase: u32, nombre: &str, valor: i32| {
            let mut r = MedidaRed { clase, valor, ..MedidaRed::default() };
            administrador::fijar_texto(&mut r.nombre, nombre);
            lista.push(r);
        };
        let entero = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        m.temperaturas.iter().for_each(|(n, v)| agregar(medida::TEMPERATURA, n, *v));
        m.relojes.iter().for_each(|(n, v)| agregar(medida::RELOJ, n, entero(*v)));
        m.ventiladores.iter().for_each(|(n, v)| agregar(medida::VENTILADOR, n, entero(*v)));
        m.uso.iter().for_each(|(n, v)| agregar(medida::USO, n, entero(*v)));
        if let Some(v) = m.potencia_mw {
            agregar(medida::POTENCIA, "", entero(v));
        }
        Ok(lista)
    }

    pub fn fijar_perfil(&mut self, id: u32, cual: u64) -> Result<(), Fallo> {
        let perfil = match cual {
            perfil::AHORRO => Perfil::Ahorro,
            perfil::AUTOMATICO => Perfil::Automatico,
            perfil::RENDIMIENTO => Perfil::Rendimiento,
            otro => return Err(Fallo::argumento(format!("perfil {} desconocido", otro))),
        };
        Ok(self.controlador_de(id)?.fijar_perfil(perfil)?)
    }

    /// Reinicia una gráfica a pedido; lo que había se repone como tras un cuelgue.
    pub fn reiniciar_grafica(&mut self, id: u32) -> Result<(), Fallo> {
        let sucesos = self.controlador_de(id)?.reiniciar()?;
        self.anotar(format!("la gráfica {} se reinició a pedido", id));
        if self.es_principal(id) {
            self.rearmar_vsync();
            self.atender_sucesos(sucesos);
        } else {
            self.atender_sucesos_de(id, sucesos);
        }
        Ok(())
    }

    // --- El cambio atómico ---------------------------------------------------------------

    /// El modo que tiene o va a tener una pantalla.
    fn modo_puesto(&mut self, grafica: u32, conector: u32, cambio: &CambioPantalla) -> Option<Modo> {
        if let Some(Senal::Encender(e)) = &cambio.senal {
            return Some(e.modo);
        }
        let c = self.controlador_de(grafica).ok()?;
        c.encendidas().into_iter().find(|e| e.conector == conector).map(|e| e.modo)
    }

    /// Cambia los números de superficie por los de búfer, mirando que cada una
    /// sea de la conexión y de esa gráfica y que no se lea fuera de ella.
    fn traducir(&mut self, clave: u64, grafica: u32, cambio: &mut CambioPantalla, puede: &Capacidades) -> Result<(), Fallo> {
        let conector = cambio.conector;
        let modo = self.modo_puesto(grafica, conector, cambio);
        for p in &mut cambio.planos {
            let Some(e) = &mut p.estado else { continue };
            let id = e.bufer;
            e.bufer = self.superficie_en(clave, id, grafica)?;
            let s = self.superficie(clave, id)?.datos;
            if s.sistema != 0 && !puede.muestra_sistema {
                return Err(Fallo::argumento(format!("la superficie {} está en memoria del sistema: no se puede mostrar", id)));
            }
            let cabe = |de: u32, largo: u32, total: u32| largo != 0 && de.checked_add(largo).is_some_and(|fin| fin <= total);
            match (e.origen, p.plano, &modo) {
                (Some(z), _, _) => {
                    if !cabe(z.x, z.ancho, s.ancho) || !cabe(z.y, z.alto, s.alto) {
                        return Err(Fallo::argumento(format!("la zona {:?} no está en la superficie {} de {}×{}", z, id, s.ancho, s.alto)));
                    }
                }
                (None, ClasePlano::Primario, Some(m)) => {
                    let (ancho, alto) =
                        if matches!(e.giro, Giro::Grados90 | Giro::Grados270) { (m.alto, m.ancho) } else { (m.ancho, m.alto) };
                    if s.ancho < ancho || s.alto < alto {
                        return Err(Fallo::argumento(format!(
                            "la superficie {} mide {}×{} y hacen falta {}×{}",
                            id, s.ancho, s.alto, ancho, alto
                        )));
                    }
                }
                _ => {}
            }
        }
        if let Some(Some(f)) = &mut cambio.cursor {
            f.bufer = self.superficie_en(clave, f.bufer, grafica)?;
        }
        if let Some(Senal::Encender(e)) = &cambio.senal {
            let modo = e.modo;
            let puesto = self.controlador_de(grafica)?.encendidas().into_iter().any(|x| x.conector == conector && mismo_modo(&x.modo, &modo));
            // Una pantalla virtual toma cualquier medida que admita su
            // controlador, que la comprueba al encender.
            let libre = self.controlador_de(grafica)?.conectores()?.iter().any(|c| c.id == conector && c.tipo == TipoConector::Virtual);
            if !puesto && !libre && !self.modos_de(grafica, conector)?.iter().any(|m| mismo_modo(m, &modo)) {
                return Err(Fallo::argumento(format!(
                    "modo {}×{} a {} kHz: el monitor del conector {} no lo declara",
                    modo.ancho, modo.alto, modo.reloj_khz, conector
                )));
            }
            let tenia = self.puestas.get(&(grafica, conector)).is_some_and(|p| primario(&p.cambio).is_some());
            if primario(cambio).is_none() && !tenia {
                return Err(Fallo::argumento(format!("encender el conector {} lleva una superficie en el plano principal", conector)));
            }
        }
        Ok(())
    }

    /// `CAMBIAR`: todas las pantallas de la lista, o ninguna. Entre gráficas
    /// distintas no hay un mismo blanqueo: van una detrás de otra, y si una falla
    /// las anteriores vuelven a lo que tenían.
    pub fn cambiar_pantallas(
        &mut self,
        clave: u64,
        lista: Vec<EnGrafica>,
        cuando_red: u32,
        marca: u64,
        solo_comprobar: bool,
    ) -> Result<(), Fallo> {
        self.exigir_duena(clave)?;
        let momento = match cuando_red {
            cuando::AHORA => Cuando::Ahora,
            cuando::EN_VSYNC => Cuando::EnVsync,
            cuando::CON_AVISO => Cuando::ConAviso(marca),
            cuando::INMEDIATO => Cuando::Inmediato,
            otro => return Err(Fallo::argumento(format!("cuándo {} desconocido", otro))),
        };
        let mut grupos: Vec<(u32, Vec<CambioPantalla>)> = Vec::new();
        for EnGrafica { grafica, mut cambio } in lista {
            let k = self.controlador_de(grafica)?.capacidades();
            match momento {
                Cuando::ConAviso(_) if !k.cambio_con_aviso => {
                    return Err(Fallo::nuevo(Error::NoSoportado, format!("la gráfica {} no avisa cuándo entra un cambio", grafica)));
                }
                Cuando::Inmediato if !k.inmediato => {
                    return Err(Fallo::nuevo(Error::NoSoportado, format!("la gráfica {} no cambia a mitad de cuadro", grafica)));
                }
                _ => {}
            }
            exigir_capacidad(&cambio, &k)?;
            self.traducir(clave, grafica, &mut cambio, &k)?;
            match grupos.iter_mut().find(|g| g.0 == grafica) {
                Some((_, suyos)) if suyos.iter().any(|c| c.conector == cambio.conector) => {
                    return Err(Fallo::argumento(format!("el conector {} de la gráfica {} va dos veces", cambio.conector, grafica)));
                }
                Some((_, suyos)) => suyos.push(cambio),
                None => grupos.push((grafica, alloc::vec![cambio])),
            }
        }
        // Un conector que ya no existe (una rama de DisplayPort que se fue) no se
        // apaga: solo se olvida.
        for (grafica, cambios) in &mut grupos {
            if !cambios.iter().any(|c| matches!(c.senal, Some(Senal::Apagar))) {
                continue;
            }
            let hay: Vec<u32> = self.controlador_de(*grafica)?.conectores()?.iter().map(|c| c.id).collect();
            let idos: Vec<u32> = cambios
                .iter()
                .filter(|c| matches!(c.senal, Some(Senal::Apagar)) && !hay.contains(&c.conector))
                .map(|c| c.conector)
                .collect();
            cambios.retain(|c| !idos.contains(&c.conector));
            if !solo_comprobar {
                idos.iter().for_each(|c| drop(self.puestas.remove(&(*grafica, *c))));
            }
        }
        grupos.retain(|g| !g.1.is_empty());
        // Cambiar solo lo que se ve en una gráfica, que es cada cuadro, lo revisa `aplicar`.
        let llano = |c: &CambioPantalla| c.senal.is_none() && c.variable.is_none();
        if solo_comprobar || grupos.len() > 1 || !grupos.iter().all(|g| g.1.iter().all(llano)) {
            for (grafica, cambios) in &grupos {
                self.controlador_de(*grafica)?.comprobar(cambios)?;
            }
        }
        if solo_comprobar || grupos.is_empty() {
            return Ok(());
        }
        // La principal al final: es la única que no hace falta deshacer.
        grupos.sort_by_key(|g| self.es_principal(g.0));
        let toca_senal = grupos.iter().any(|(g, l)| self.es_principal(*g) && l.iter().any(|c| c.senal.is_some()));
        if toca_senal {
            self.apagar_audio();
            self.rearmar_vsync();
        }
        let mut hecho = Ok(());
        let mut aplicados = 0;
        for (grafica, cambios) in &grupos {
            let puesto: Result<(), Fallo> = match self.controlador_de(*grafica) {
                Ok(c) => c.aplicar(cambios, momento).map_err(Fallo::from),
                Err(f) => Err(f),
            };
            if let Err(f) = puesto {
                hecho = Err(f);
                break;
            }
            aplicados += 1;
        }
        if hecho.is_err() {
            for (grafica, cambios) in grupos.iter().take(aplicados) {
                self.deshacer(*grafica, cambios);
            }
        } else {
            for (grafica, cambios) in &grupos {
                cambios.iter().for_each(|c| self.anotar_cambio(*grafica, c));
            }
        }
        if toca_senal {
            self.encender_audio();
        }
        hecho
    }

    /// Vuelve a poner lo que esas pantallas tenían antes de un cambio.
    fn deshacer(&mut self, grafica: u32, cambios: &[CambioPantalla]) {
        let antes: Vec<CambioPantalla> = cambios
            .iter()
            .map(|c| match self.puestas.get(&(grafica, c.conector)) {
                Some(p) => p.cambio.clone(),
                None => CambioPantalla { senal: Some(Senal::Apagar), ..CambioPantalla::de(c.conector) },
            })
            .collect();
        let Ok(c) = self.controlador_de(grafica) else { return };
        if let Err(f) = c.aplicar(&antes, Cuando::Ahora) {
            self.anotar(format!("FALLO al volver a lo que había en la gráfica {}: {}", grafica, f));
        }
    }

    /// Un cambio que ya entró.
    fn anotar_cambio(&mut self, grafica: u32, c: &CambioPantalla) {
        let conector = c.conector;
        let enciende = matches!(c.senal, Some(Senal::Encender(_)));
        let del_nucleo =
            self.sigue_el_nucleo(grafica, conector) || (enciende && self.es_principal(grafica) && !self.hay_fijado());
        if matches!(c.senal, Some(Senal::Apagar)) {
            self.puestas.remove(&(grafica, conector));
        } else {
            let p = self.puestas.entry((grafica, conector)).or_default();
            p.cambio.conector = conector;
            fundir(&mut p.cambio, c);
        }
        if !del_nucleo {
            return;
        }
        let imagen = primario(c).and_then(|e| self.superficie_de(grafica, e.bufer));
        self.tras_cambio(conector, c, imagen);
        if self.salida_apagada() {
            self.heredar_nucleo(grafica);
        }
    }

    /// La pantalla que seguía el núcleo se apagó: que siga otra encendida.
    fn heredar_nucleo(&mut self, grafica: u32) {
        let otra = self
            .puestas
            .iter()
            .find(|((g, _), p)| *g == grafica && matches!(p.cambio.senal, Some(Senal::Encender(_))) && primario(&p.cambio).is_some())
            .map(|((_, conector), p)| (*conector, p.cambio.clone()));
        if let Some((conector, cambio)) = otra {
            let imagen = primario(&cambio).and_then(|e| self.superficie_de(grafica, e.bufer));
            self.tras_cambio(conector, &cambio, imagen);
        }
    }

    fn superficie_de(&self, grafica: u32, bufer: u32) -> Option<u32> {
        self.superficies.iter().find(|(_, s)| s.grafica == grafica && s.bufer == bufer).map(|(id, _)| *id)
    }

    /// Si una pantalla puesta por `CAMBIAR` usa la superficie.
    pub fn en_pantalla(&self, id: u32) -> bool {
        let Some(s) = self.superficies.get(&id) else { return false };
        self.puestas.iter().filter(|((g, _), _)| *g == s.grafica).any(|(_, p)| {
            p.cambio.planos.iter().filter_map(|x| x.estado.as_ref()).any(|e| e.bufer == s.bufer)
                || p.cambio.cursor.flatten().is_some_and(|f| f.bufer == s.bufer)
        })
    }

    /// `FIJAR_MODO` y `MOSTRAR` también cambian lo que hay que reponer.
    pub fn anotar_imagen(&mut self, grafica: u32, conector: u32, bufer: u32) {
        if let Some(p) = self.puestas.get_mut(&(grafica, conector)) {
            fundir(&mut p.cambio, &CambioPantalla::mostrar(conector, bufer));
        }
    }

    /// Con qué señal se había pedido ese modo (bits, HDR, colorimetría).
    pub fn senal_pedida(&self, conector: u32, modo: &Modo) -> Encender {
        let Some(principal) = self.id_principal() else { return Encender::default() };
        match self.puestas.get(&(principal, conector)).and_then(|p| p.cambio.senal.as_ref()) {
            Some(Senal::Encender(e)) if mismo_modo(&e.modo, modo) => (**e).clone(),
            _ => Encender::default(),
        }
    }

    // --- Reponer y soltar ----------------------------------------------------------------

    /// Vuelve a aplicar lo de una pantalla que no sigue el núcleo.
    pub fn reponer_puesta(&mut self, grafica: u32, conector: u32) {
        if self.sigue_el_nucleo(grafica, conector) {
            return;
        }
        let Some(p) = self.puestas.get(&(grafica, conector)) else { return };
        let (cambio, cuadros) = (p.cambio.clone(), p.cuadros);
        let Ok(c) = self.controlador_de(grafica) else { return };
        let hecho = c.aplicar(core::slice::from_ref(&cambio), Cuando::Ahora);
        if cuadros {
            let _ = c.avisar_vsync(conector, true);
        }
        if let Err(f) = hecho {
            self.anotar(format!("FALLO al reponer la pantalla del conector {} de la gráfica {}: {}", conector, grafica, f));
        }
    }

    /// Todas las de una gráfica, menos la que sigue el núcleo.
    pub fn reponer_puestas(&mut self, grafica: u32) {
        let suyas: Vec<u32> = self.puestas.keys().filter(|p| p.0 == grafica).map(|p| p.1).collect();
        suyas.into_iter().for_each(|c| self.reponer_puesta(grafica, c));
    }

    /// Las de las gráficas que no son la principal.
    pub fn reponer_otras(&mut self) {
        let otras: Vec<u32> = self.en_marcha().into_iter().filter(|g| !self.es_principal(*g)).collect();
        otras.into_iter().for_each(|g| self.reponer_puestas(g));
    }

    /// Lo que la pantalla del núcleo tenía además del modo y la imagen.
    pub fn reponer_extras(&mut self, conector: u32) {
        let Some(principal) = self.id_principal() else { return };
        let Some(p) = self.puestas.get(&(principal, conector)) else { return };
        let mut cambio = CambioPantalla { senal: None, ..p.cambio.clone() };
        cambio.planos.retain(|x| x.plano != ClasePlano::Primario);
        let vacio = cambio.planos.is_empty()
            && cambio.cursor.is_none()
            && cambio.gama.is_none()
            && cambio.matriz.is_none()
            && cambio.variable.is_none();
        if vacio || self.salida_apagada() {
            return;
        }
        let Ok(c) = self.controlador() else { return };
        if let Err(f) = c.aplicar(&[cambio], Cuando::Ahora) {
            self.anotar(format!("FALLO al reponer los planos y colores de la pantalla: {}", f));
        }
    }

    /// Ya no hay dueña: las otras gráficas vuelven a lo que dejó el firmware (la
    /// principal lo hace quien llama).
    pub fn soltar_puestas(&mut self) {
        let mut tocadas: Vec<u32> = core::mem::take(&mut self.puestas).into_keys().map(|p| p.0).collect();
        tocadas.dedup();
        for grafica in tocadas {
            if self.es_principal(grafica) {
                continue;
            }
            let Ok(c) = self.controlador_de(grafica) else { continue };
            for f in c.restaurar() {
                self.anotar(format!("FALLO al {} (gráfica {})", f, grafica));
            }
        }
    }

    /// La gráfica ya no está.
    pub fn olvidar_puestas(&mut self, grafica: u32) {
        self.puestas.retain(|p, _| p.0 != grafica);
    }

    // --- Avisos --------------------------------------------------------------------------

    /// `None`: la gráfica principal.
    pub fn avisar_conexion(&mut self, grafica: Option<u32>, conector: u32, conectado: bool) {
        self.edids.clear();
        let Some(grafica) = grafica.or_else(|| self.id_principal()) else { return };
        self.avisar_pantalla(evento::PANTALLAS, grafica, conector, u64::from(conectado), 0);
    }

    pub fn avisar_grafica(&mut self, id: u32) {
        self.edids.clear();
        let estado = self.estado_de(id);
        self.avisar_pantalla(evento::GRAFICAS, id, u32::MAX, u64::from(estado), 0);
    }

    pub fn avisar_cuadro(&mut self, grafica: u32, conector: u32, instante: i64) {
        if self.puestas.get(&(grafica, conector)).is_some_and(|p| p.cuadros) {
            self.avisar_pantalla(evento::CUADRO, grafica, conector, 0, instante);
        }
    }

    pub fn pedir_cuadros(&mut self, clave: u64, grafica: u32, conector: u32, si: bool) -> Result<(), Fallo> {
        self.exigir_duena(clave)?;
        if self.sigue_el_nucleo(grafica, conector) {
            return Err(Fallo::argumento(String::from("los cuadros de la pantalla principal llegan con evento::VSYNC")));
        }
        if !self.puestas.contains_key(&(grafica, conector)) {
            return Err(Fallo::nuevo(Error::EstadoIncorrecto, format!("el conector {} no está encendido", conector)));
        }
        if !self.controlador_de(grafica)?.avisar_vsync(conector, si)? && si {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la gráfica {} no avisa cada cuadro", grafica)));
        }
        if let Some(p) = self.puestas.get_mut(&(grafica, conector)) {
            p.cuadros = si;
        }
        Ok(())
    }

    /// Los monitores de las gráficas que no son la principal, sin avisar.
    pub fn mirar_otras(&mut self) {
        for (i, ahora) in self.conectores_de_otras() {
            self.graficas[i].conectados = ahora;
        }
    }

    fn conectores_de_otras(&mut self) -> Vec<(usize, Vec<(u32, bool)>)> {
        let mut lista = Vec::new();
        for i in 0..self.graficas.len() {
            let id = self.graficas[i].id;
            if self.es_principal(id) {
                continue;
            }
            let Some(l) = self.controlador_de(id).ok().and_then(|c| c.conectores().ok()) else { continue };
            lista.push((i, l.iter().map(|c| (c.id, c.conectado)).collect()));
        }
        lista
    }

    /// Avisa lo que se conectó o desconectó en ellas y repone la imagen de un
    /// monitor que volvió.
    pub fn revisar_otras(&mut self) {
        if !self.suscritos(evento::PANTALLAS) && self.puestas.is_empty() {
            return;
        }
        for (i, ahora) in self.conectores_de_otras() {
            let id = self.graficas[i].id;
            let antes = core::mem::replace(&mut self.graficas[i].conectados, ahora.clone());
            for (c, _) in antes.iter().filter(|(c, con)| *con && !ahora.iter().any(|a| a.0 == *c)) {
                self.avisar_conexion(Some(id), *c, false);
            }
            for &(c, conectado) in &ahora {
                if antes.contains(&(c, conectado)) || (!conectado && !antes.iter().any(|a| a.0 == c)) {
                    continue;
                }
                self.avisar_conexion(Some(id), c, conectado);
                if conectado {
                    self.reponer_puesta(id, c);
                }
            }
        }
    }

    pub fn informe_varias(&self) -> String {
        let mut s = String::new();
        for ((grafica, conector), p) in &self.puestas {
            let modo = match &p.cambio.senal {
                Some(Senal::Encender(e)) => format!("{}×{}", e.modo.ancho, e.modo.alto),
                _ => String::from("con el modo que tenía"),
            };
            s.push_str(&format!("pantalla {} de la gráfica {}: {}, {} planos\n", conector, grafica, modo, p.cambio.planos.len()));
        }
        for (id, c) in &self.codecs {
            s.push_str(&format!("códec {} de la conexión {}, en la gráfica {}\n", id, c.duena, c.grafica));
        }
        s
    }
}
