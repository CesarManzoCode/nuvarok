//! Cómo se comportan las ventanas: lo de `[ventanas]`, `[foco]`, `[iman]`,
//! `[espacios]`, `[grupos]` y la parte de `[titulo]` que decide medidas.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;

use crate::acomodos::Clase;
use crate::gestor::{Medidas, alto_de_titulo};
use crate::reglas::{Patron, lados};

/// Qué hace el ratón con el foco del teclado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocoDelRaton {
    /// Lo mueve el clic.
    No,
    /// Lo mueve pasar por encima.
    Si,
    /// Ni el clic.
    Nunca,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlCerrar {
    /// La que lo tuvo antes.
    Anterior,
    /// La que sigue en el acomodo.
    Siguiente,
    BajoElPuntero,
}

/// Una ventana nueva, o la que pide el foco, debajo de otra a pantalla completa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BajoCompleta {
    Ignorar,
    /// La nueva queda a pantalla completa en vez de la otra.
    Relevar,
    /// La otra deja de estarlo.
    Salir,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdaYVuelta {
    No,
    Si,
    PorPantalla,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meter {
    No,
    Si,
    /// Solo al soltarla en la barra de pestañas.
    EnLaBarra,
}

#[derive(Clone, Debug)]
pub struct BotonDeTitulo {
    pub nombre: String,
    pub a_la_derecha: bool,
    /// Medidas en puntos; 0 = cuadrado del alto del título.
    pub ancho: i32,
}

#[derive(Clone, Debug)]
pub struct Conducta {
    /// Salió de la configuración, y no solo de `Medidas`.
    pub leida: bool,
    pub acomodo: Clase,
    pub separacion: [i32; 4],
    pub margen: [i32; 4],
    pub margen_flotantes: [i32; 4],
    pub borde: i32,
    /// Lo que se agarra de un borde aunque se vea más fino.
    pub agarre: i32,
    pub estirar_en_bordes: bool,
    /// Lados que se estiran con súper y clic derecho; 0 = la esquina más cercana.
    pub esquina: u8,
    pub umbral_de_arrastre: i32,
    pub arrastrar_centrada: bool,
    pub limites_en_mosaico: bool,
    pub nuevas_dentro: bool,
    pub siempre_dentro: bool,
    pub tragar: bool,
    pub tragar_programas: Patron,
    pub tragar_salvo: Option<Patron>,
    pub bajo_completa: BajoCompleta,
    pub heredar_completa: bool,
    pub paso: i32,
    pub salta_de_pantalla: bool,
    pub cascada: i32,

    pub raton: FocoDelRaton,
    pub foco_umbral: i32,
    pub foco_encoger: i32,
    pub foco_reenfocar: bool,
    pub primer_clic_solo_enfoca: bool,
    pub al_cerrar: AlCerrar,
    pub al_pedir: bool,
    pub al_flotar_bajo_el_puntero: bool,
    pub por_borde: bool,
    pub foco_salta_de_pantalla: bool,
    pub foco_da_la_vuelta: bool,
    pub desde_completa: bool,
    pub raton_cambia_pantalla: bool,
    pub llevar_puntero: bool,
    pub puntero_a_su_sitio: bool,
    pub puntero_al_cambiar_espacio: bool,
    pub puntero_al_cambiar_pantalla: bool,
    pub madre_bloqueada: bool,
    pub rueda_fuera: bool,

    pub iman: bool,
    pub iman_ventana: i32,
    pub iman_pantalla: i32,
    pub iman_encima_bordes: bool,
    pub iman_con_huecos: bool,

    pub espacios: usize,
    pub ida_y_vuelta: IdaYVuelta,
    pub ciclos: bool,
    pub ocultar_especial: bool,
    pub cerrar_especial_vacio: bool,
    pub foco_bajo_especial: bool,
    pub entre_espacios: i32,

    pub grupo_auto: bool,
    pub grupo_meter: Meter,
    pub grupo_enfocar_sacada: bool,
    pub grupo_al_llevar: bool,
    pub grupo_tras_la_actual: bool,
    pub grupo_flotante_en_mosaico: bool,
    pub grupo_fundir: bool,
    pub grupo_fundir_en_barra: bool,
    pub grupo_ignorar_bloqueo: bool,
    pub grupo_primero: bool,
    pub grupo_barra: bool,
    pub grupo_barra_alto: i32,
    pub grupo_apiladas: bool,
    pub grupo_sola_sin_barra: bool,
    pub grupo_rueda: bool,
    pub grupo_cerrar_con_medio: bool,
    pub grupo_separacion: i32,

    pub titulo: bool,
    pub titulo_alto: i32,
    pub botones: Vec<BotonDeTitulo>,
}

impl Conducta {
    /// La de fábrica, con las medidas del estilo.
    pub fn de_medidas(m: &Medidas) -> Conducta {
        let mut c = Conducta::de(&Ajustes::default(), m);
        c.leida = false;
        c.acomodo = if m.flotante { Clase::Flotante } else { Clase::Mosaico };
        (c.separacion, c.margen) = ([m.separacion; 4], [m.margen; 4]);
        (c.titulo, c.titulo_alto) = (m.titulo != 0, alto_de_titulo(m.escala));
        c
    }

    pub fn de(a: &Ajustes, m: &Medidas) -> Conducta {
        let numero = |clave: &str, fabrica: i64, menor: i64, mayor: i64| a.entero(clave, fabrica).clamp(menor, mayor) as i32;
        let cuatro = |clave: &str, fabrica: i32| a.texto(clave).and_then(lados).unwrap_or([fabrica; 4]);
        let si = |clave: &str, fabrica: bool| a.si(clave, fabrica);
        let t = |clave: &str| a.texto(clave).unwrap_or("");
        let programas = match t("ventanas.tragar_programas") {
            "" => "terminal",
            p => p,
        };
        let alto = match numero("titulo.alto", 0, 0, 200) {
            0 => alto_de_titulo(m.escala),
            n => n * m.escala,
        };
        let botones = |clave: &str, fabrica: &'static str, a_la_derecha: bool| -> Vec<BotonDeTitulo> {
            a.texto(clave)
                .unwrap_or(fabrica)
                .split(',')
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .take(12)
                .map(|n| BotonDeTitulo {
                    nombre: String::from(n),
                    a_la_derecha,
                    ancho: a.objeto("boton_de_titulo", n, "").entero("ancho", 0).clamp(0, 400) as i32 * m.escala,
                })
                .collect()
        };
        let mut todos = botones("titulo.botones_izquierda", "", false);
        todos.extend(botones("titulo.botones_derecha", "flotar,completa,cerrar", true));
        Conducta {
            leida: true,
            acomodo: Clase::de(t("ventanas.acomodo")).unwrap_or_default(),
            separacion: cuatro("ventanas.separacion", 8),
            margen: cuatro("ventanas.margen", 12),
            margen_flotantes: cuatro("ventanas.margen_flotantes", 0),
            borde: m.borde,
            agarre: numero("ventanas.agarre_del_borde", 5, 0, 100),
            estirar_en_bordes: si("ventanas.estirar_en_bordes", true),
            esquina: match t("ventanas.esquina_al_estirar") {
                "arriba_izquierda" => 5,
                "arriba_derecha" => 6,
                "abajo_derecha" => 10,
                "abajo_izquierda" => 9,
                _ => 0,
            },
            umbral_de_arrastre: numero("ventanas.umbral_de_arrastre", 4, 0, 500),
            arrastrar_centrada: si("ventanas.arrastrar_centrada", false),
            limites_en_mosaico: si("ventanas.limites_en_mosaico", false),
            nuevas_dentro: si("ventanas.nuevas_dentro", true),
            siempre_dentro: si("ventanas.siempre_dentro", false),
            tragar: si("ventanas.tragar_terminal", false),
            tragar_programas: Patron::de(programas),
            tragar_salvo: Some(t("ventanas.tragar_salvo")).filter(|x| !x.is_empty()).map(Patron::de),
            bajo_completa: match t("ventanas.bajo_completa") {
                "ignorar" => BajoCompleta::Ignorar,
                "relevar" => BajoCompleta::Relevar,
                _ => BajoCompleta::Salir,
            },
            heredar_completa: si("ventanas.heredar_completa", false),
            paso: numero("ventanas.paso_al_mover", 0, 0, 2000),
            salta_de_pantalla: si("ventanas.mover_a_otra_pantalla", true),
            cascada: numero("ventanas.cascada", 28, 0, 200),

            raton: match t("foco.sigue_al_raton") {
                "si" => FocoDelRaton::Si,
                "nunca" => FocoDelRaton::Nunca,
                _ => FocoDelRaton::No,
            },
            foco_umbral: numero("foco.umbral", 0, 0, 1000),
            foco_encoger: numero("foco.encoger", 0, 0, 300),
            foco_reenfocar: si("foco.reenfocar", true),
            primer_clic_solo_enfoca: si("foco.primer_clic_solo_enfoca", false),
            al_cerrar: match t("foco.al_cerrar") {
                "siguiente" => AlCerrar::Siguiente,
                "bajo_el_puntero" => AlCerrar::BajoElPuntero,
                _ => AlCerrar::Anterior,
            },
            al_pedir: si("foco.al_pedirlo", true),
            al_flotar_bajo_el_puntero: si("foco.al_flotar_bajo_el_puntero", false),
            por_borde: t("foco.preferir") == "borde",
            foco_salta_de_pantalla: si("foco.salta_de_pantalla", true),
            foco_da_la_vuelta: si("foco.da_la_vuelta", false),
            desde_completa: si("foco.desde_completa", false),
            raton_cambia_pantalla: si("foco.raton_cambia_pantalla", false),
            llevar_puntero: si("foco.llevar_puntero", false),
            puntero_a_su_sitio: si("foco.puntero_a_su_sitio", false),
            puntero_al_cambiar_espacio: si("foco.puntero_al_cambiar_espacio", false),
            puntero_al_cambiar_pantalla: si("foco.puntero_al_cambiar_pantalla", false),
            madre_bloqueada: si("foco.madre_bloqueada", false),
            rueda_fuera: si("foco.rueda_fuera", false),

            iman: si("iman.activo", false),
            iman_ventana: numero("iman.ventana", 10, 0, 100),
            iman_pantalla: numero("iman.pantalla", 10, 0, 100),
            iman_encima_bordes: si("iman.encimar_bordes", false),
            iman_con_huecos: si("iman.respetar_huecos", false),

            espacios: m.espacios,
            ida_y_vuelta: match t("espacios.ida_y_vuelta") {
                "si" => IdaYVuelta::Si,
                "por_pantalla" => IdaYVuelta::PorPantalla,
                _ => IdaYVuelta::No,
            },
            ciclos: si("espacios.recordar_ciclos", true),
            ocultar_especial: si("espacios.ocultar_especial_al_cambiar", false),
            cerrar_especial_vacio: si("espacios.cerrar_especial_vacio", true),
            foco_bajo_especial: si("espacios.foco_bajo_el_especial", false),
            entre_espacios: numero("espacios.separacion", 0, 0, 500),

            grupo_auto: si("grupos.entrar_solas", true),
            grupo_meter: match t("grupos.al_arrastrar") {
                "no" => Meter::No,
                "en_la_barra" => Meter::EnLaBarra,
                _ => Meter::Si,
            },
            grupo_enfocar_sacada: si("grupos.enfocar_la_sacada", true),
            grupo_al_llevar: si("grupos.entrar_al_llevar", false),
            grupo_tras_la_actual: si("grupos.tras_la_actual", true),
            grupo_flotante_en_mosaico: si("grupos.flotante_en_mosaico", false),
            grupo_fundir: si("grupos.fundir_al_arrastrar", true),
            grupo_fundir_en_barra: si("grupos.fundir_en_la_barra", true),
            grupo_ignorar_bloqueo: si("grupos.ignorar_bloqueo", false),
            grupo_primero: si("grupos.foco_recorre_pestanas", false),
            grupo_barra: si("grupos.barra", true),
            grupo_barra_alto: match numero("grupos.barra_alto", 0, 0, 200) {
                0 => alto_de_titulo(m.escala),
                n => n * m.escala,
            },
            grupo_apiladas: si("grupos.apiladas", false),
            grupo_sola_sin_barra: si("grupos.sola_sin_barra", false),
            grupo_rueda: si("grupos.rueda", true),
            grupo_cerrar_con_medio: si("grupos.cerrar_con_el_medio", true),
            grupo_separacion: numero("grupos.separacion", 0, 0, 100),

            titulo: si("titulo.visible", true),
            titulo_alto: alto,
            botones: todos,
        }
    }

    /// Si una ventana de ese programa puede quedar tragada por la que abrió.
    pub fn traga(&self, programa: &str, titulo: &str) -> bool {
        self.tragar && self.tragar_programas.casa(programa) && self.tragar_salvo.as_ref().is_none_or(|s| !s.casa(titulo))
    }
}
