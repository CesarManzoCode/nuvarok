//! Los usos de HID que se entienden (HID Usage Tables 1.5), completos: la página
//! en los 16 bits altos.

pub const fn uso(pagina: u16, id: u16) -> u32 {
    (pagina as u32) << 16 | id as u32
}

pub const fn pagina(uso: u32) -> u16 {
    (uso >> 16) as u16
}

pub const fn id(uso: u32) -> u16 {
    uso as u16
}

/// Páginas.
pub mod pag {
    pub const ESCRITORIO: u16 = 0x01;
    pub const SIMULACION: u16 = 0x02;
    pub const TECLADO: u16 = 0x07;
    pub const LED: u16 = 0x08;
    pub const BOTON: u16 = 0x09;
    pub const CONSUMIDOR: u16 = 0x0c;
    pub const DIGITALIZADOR: u16 = 0x0d;
    pub const FUERZA: u16 = 0x0f;
}

/// Escritorio genérico (página 1).
pub mod escritorio {
    use super::{pag::ESCRITORIO, uso};
    pub const PUNTERO: u32 = uso(ESCRITORIO, 0x01);
    pub const RATON: u32 = uso(ESCRITORIO, 0x02);
    pub const PALANCA: u32 = uso(ESCRITORIO, 0x04);
    pub const MANDO: u32 = uso(ESCRITORIO, 0x05);
    pub const TECLADO: u32 = uso(ESCRITORIO, 0x06);
    pub const NUMERICO: u32 = uso(ESCRITORIO, 0x07);
    pub const MULTIEJE: u32 = uso(ESCRITORIO, 0x08);
    pub const X: u32 = uso(ESCRITORIO, 0x30);
    pub const Y: u32 = uso(ESCRITORIO, 0x31);
    pub const Z: u32 = uso(ESCRITORIO, 0x32);
    pub const RX: u32 = uso(ESCRITORIO, 0x33);
    pub const RY: u32 = uso(ESCRITORIO, 0x34);
    pub const RZ: u32 = uso(ESCRITORIO, 0x35);
    pub const DESLIZADOR: u32 = uso(ESCRITORIO, 0x36);
    pub const DIAL: u32 = uso(ESCRITORIO, 0x37);
    pub const RUEDA: u32 = uso(ESCRITORIO, 0x38);
    pub const CRUZ: u32 = uso(ESCRITORIO, 0x39);
    pub const MULTIPLICADOR: u32 = uso(ESCRITORIO, 0x48);
    pub const SISTEMA: u32 = uso(ESCRITORIO, 0x80);
    pub const CRUZ_ARRIBA: u32 = uso(ESCRITORIO, 0x90);
    pub const CRUZ_ABAJO: u32 = uso(ESCRITORIO, 0x91);
    pub const CRUZ_DERECHA: u32 = uso(ESCRITORIO, 0x92);
    pub const CRUZ_IZQUIERDA: u32 = uso(ESCRITORIO, 0x93);
}

/// Simulación (página 2): volantes y pedales.
pub mod simulacion {
    use super::{pag::SIMULACION, uso};
    pub const VUELO: u32 = uso(SIMULACION, 0x01);
    pub const AUTO: u32 = uso(SIMULACION, 0x02);
    pub const TIMON: u32 = uso(SIMULACION, 0xba);
    pub const POTENCIA: u32 = uso(SIMULACION, 0xbb);
    pub const ACELERADOR: u32 = uso(SIMULACION, 0xc4);
    pub const FRENO: u32 = uso(SIMULACION, 0xc5);
    pub const EMBRAGUE: u32 = uso(SIMULACION, 0xc6);
    pub const DIRECCION: u32 = uso(SIMULACION, 0xc8);
}

/// Fuerza de la batería (página 6).
pub const BATERIA: u32 = uso(0x06, 0x20);
/// Desplazamiento horizontal (consumidor, `AC Pan`).
pub const PANORAMA: u32 = uso(pag::CONSUMIDOR, 0x238);
pub const CONTROL_CONSUMIDOR: u32 = uso(pag::CONSUMIDOR, 0x01);
/// El teclado avisa con este uso que hay más teclas de las que sabe contar.
pub const TECLAS_DE_MAS: u32 = uso(pag::TECLADO, 0x01);

/// Digitalizadores (página 0x0D).
pub mod dig {
    use super::{pag::DIGITALIZADOR, uso};
    pub const DIGITALIZADOR_GENERICO: u32 = uso(DIGITALIZADOR, 0x01);
    pub const LAPIZ: u32 = uso(DIGITALIZADOR, 0x02);
    pub const PANTALLA: u32 = uso(DIGITALIZADOR, 0x04);
    pub const PANEL: u32 = uso(DIGITALIZADOR, 0x05);
    pub const CONFIGURACION: u32 = uso(DIGITALIZADOR, 0x0e);
    pub const DEDO: u32 = uso(DIGITALIZADOR, 0x22);
    pub const PRESION: u32 = uso(DIGITALIZADOR, 0x30);
    pub const EN_ALCANCE: u32 = uso(DIGITALIZADOR, 0x32);
    pub const BATERIA: u32 = uso(DIGITALIZADOR, 0x3b);
    pub const INVERTIDO: u32 = uso(DIGITALIZADOR, 0x3c);
    pub const INCLINACION_X: u32 = uso(DIGITALIZADOR, 0x3d);
    pub const INCLINACION_Y: u32 = uso(DIGITALIZADOR, 0x3e);
    pub const AZIMUT: u32 = uso(DIGITALIZADOR, 0x3f);
    pub const ALTITUD: u32 = uso(DIGITALIZADOR, 0x40);
    pub const GIRO: u32 = uso(DIGITALIZADOR, 0x41);
    pub const TECLAS_TABLETA: u32 = uso(DIGITALIZADOR, 0x39);
    pub const PUNTA: u32 = uso(DIGITALIZADOR, 0x42);
    pub const BOTON_CUERPO: u32 = uso(DIGITALIZADOR, 0x44);
    pub const BORRADOR: u32 = uso(DIGITALIZADOR, 0x45);
    pub const CONFIANZA: u32 = uso(DIGITALIZADOR, 0x47);
    pub const ANCHO: u32 = uso(DIGITALIZADOR, 0x48);
    pub const ALTO: u32 = uso(DIGITALIZADOR, 0x49);
    pub const CONTACTO: u32 = uso(DIGITALIZADOR, 0x51);
    pub const MODO: u32 = uso(DIGITALIZADOR, 0x52);
    pub const CUENTA: u32 = uso(DIGITALIZADOR, 0x54);
    pub const MAXIMO: u32 = uso(DIGITALIZADOR, 0x55);
    pub const RELOJ: u32 = uso(DIGITALIZADOR, 0x56);
    pub const SUPERFICIE: u32 = uso(DIGITALIZADOR, 0x57);
    pub const BOTONES: u32 = uso(DIGITALIZADOR, 0x58);
    pub const TIPO_PANEL: u32 = uso(DIGITALIZADOR, 0x59);
    pub const SEGUNDO_BOTON_CUERPO: u32 = uso(DIGITALIZADOR, 0x5a);
    pub const SERIE: u32 = uso(DIGITALIZADOR, 0x5b);
    /// El certificado de Windows para paneles de precisión (256 bytes).
    pub const CERTIFICADO: u32 = uso(0xff00, 0xc5);
}

/// Fuerzas (PID 1.0, página 0x0F).
pub mod fuerza {
    use super::{pag::FUERZA, uso};
    pub const PONER_EFECTO: u32 = uso(FUERZA, 0x21);
    pub const INDICE: u32 = uso(FUERZA, 0x22);
    pub const DESPLAZAMIENTO_BLOQUE: u32 = uso(FUERZA, 0x23);
    pub const TIPO: u32 = uso(FUERZA, 0x25);
    pub const CONSTANTE: u32 = uso(FUERZA, 0x26);
    pub const RAMPA: u32 = uso(FUERZA, 0x27);
    pub const CUADRADA: u32 = uso(FUERZA, 0x30);
    pub const SENOIDE: u32 = uso(FUERZA, 0x31);
    pub const TRIANGULAR: u32 = uso(FUERZA, 0x32);
    pub const SIERRA_SUBE: u32 = uso(FUERZA, 0x33);
    pub const SIERRA_BAJA: u32 = uso(FUERZA, 0x34);
    pub const RESORTE: u32 = uso(FUERZA, 0x40);
    pub const AMORTIGUADOR: u32 = uso(FUERZA, 0x41);
    pub const INERCIA: u32 = uso(FUERZA, 0x42);
    pub const FRICCION: u32 = uso(FUERZA, 0x43);
    pub const DURACION: u32 = uso(FUERZA, 0x50);
    pub const MUESTREO: u32 = uso(FUERZA, 0x51);
    pub const GANANCIA: u32 = uso(FUERZA, 0x52);
    pub const DISPARADOR: u32 = uso(FUERZA, 0x53);
    pub const REPETICION_DISPARADOR: u32 = uso(FUERZA, 0x54);
    pub const EJES: u32 = uso(FUERZA, 0x55);
    pub const CON_DIRECCION: u32 = uso(FUERZA, 0x56);
    pub const DIRECCION: u32 = uso(FUERZA, 0x57);
    pub const PONER_ENVOLVENTE: u32 = uso(FUERZA, 0x5a);
    pub const ATAQUE_NIVEL: u32 = uso(FUERZA, 0x5b);
    pub const ATAQUE_TIEMPO: u32 = uso(FUERZA, 0x5c);
    pub const CAIDA_NIVEL: u32 = uso(FUERZA, 0x5d);
    pub const CAIDA_TIEMPO: u32 = uso(FUERZA, 0x5e);
    pub const PONER_CONDICION: u32 = uso(FUERZA, 0x5f);
    pub const CENTRO: u32 = uso(FUERZA, 0x60);
    pub const COEF_POSITIVO: u32 = uso(FUERZA, 0x61);
    pub const COEF_NEGATIVO: u32 = uso(FUERZA, 0x62);
    pub const TOPE_POSITIVO: u32 = uso(FUERZA, 0x63);
    pub const TOPE_NEGATIVO: u32 = uso(FUERZA, 0x64);
    pub const ZONA_MUERTA: u32 = uso(FUERZA, 0x65);
    pub const PONER_PERIODICA: u32 = uso(FUERZA, 0x6e);
    pub const DESVIO: u32 = uso(FUERZA, 0x6f);
    pub const MAGNITUD: u32 = uso(FUERZA, 0x70);
    pub const FASE: u32 = uso(FUERZA, 0x71);
    pub const PERIODO: u32 = uso(FUERZA, 0x72);
    pub const PONER_CONSTANTE: u32 = uso(FUERZA, 0x73);
    pub const PONER_RAMPA: u32 = uso(FUERZA, 0x74);
    pub const RAMPA_INICIO: u32 = uso(FUERZA, 0x75);
    pub const RAMPA_FIN: u32 = uso(FUERZA, 0x76);
    pub const OPERAR_EFECTO: u32 = uso(FUERZA, 0x77);
    pub const OP_EMPEZAR: u32 = uso(FUERZA, 0x79);
    pub const OP_PARAR: u32 = uso(FUERZA, 0x7b);
    pub const REPETICIONES: u32 = uso(FUERZA, 0x7c);
    pub const INFORME_GANANCIA: u32 = uso(FUERZA, 0x7d);
    pub const GANANCIA_APARATO: u32 = uso(FUERZA, 0x7e);
    pub const RESERVA: u32 = uso(FUERZA, 0x7f);
    pub const SIMULTANEOS: u32 = uso(FUERZA, 0x83);
    pub const CARGA_DE_BLOQUE: u32 = uso(FUERZA, 0x89);
    pub const ESTADO_CARGA: u32 = uso(FUERZA, 0x8b);
    pub const CARGA_BIEN: u32 = uso(FUERZA, 0x8c);
    pub const CARGA_LLENO: u32 = uso(FUERZA, 0x8d);
    pub const LIBERAR_BLOQUE: u32 = uso(FUERZA, 0x90);
    pub const CONTROL: u32 = uso(FUERZA, 0x96);
    pub const MOTORES_SI: u32 = uso(FUERZA, 0x97);
    pub const PARAR_TODO: u32 = uso(FUERZA, 0x99);
    pub const REINICIAR: u32 = uso(FUERZA, 0x9a);
    pub const ESPERA_INICIAL: u32 = uso(FUERZA, 0xa7);
    pub const POOL_DEL_APARATO: u32 = uso(FUERZA, 0xa9);
    pub const CREAR_BLOQUE: u32 = uso(FUERZA, 0xab);
}
