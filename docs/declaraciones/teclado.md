---
id: teclado
tipo: declaracion
capa: pieza
codigo: usuario/teclado
depende_de: [comun, biblioteca, entorno, usb]
decisiones: [D-029]
errores: []
zonas_protegidas: []
---

# teclado

## Qué hace y qué promete
Traduce los avisos de teclas (`EventoUsb`, posiciones HID) a `entorno::Tecla`
según las claves `teclado.*` de la configuración ([I-122](../investigacion/externa/I-122.md)).

- **Distribuciones**: `latinoamericano`, `espanol` e `ingles` con sus tablas
  propias; las de xkeyboard-config (`us(dvorak)`, `de(neo)`, `ru`…) y las de
  CLDR (`win:…`) como datos, con hasta ocho niveles, muertas y bloqueo de
  mayúsculas por tecla. Una desconocida cae en `latinoamericano`.
- **Componer**: las reglas de libX11 y las cadenas de CLDR.
- **Cambio**: entre `distribucion`, `distribuciones` y `metodo` con el atajo de
  `cambiar_con`. Con una sola no se intercepta ninguna tecla.
- **Datos**: `teclado.dat`, un solo archivo del paquete de arranque que
  `cargar` mapea de solo lectura y todos comparten. Sin él quedan las tres
  propias y ningún diccionario.
- **Métodos de entrada**: coreano de dos y tres juegos, japonés (romaji a kana
  y kanji), pinyin y zhuyin. `panel()` da lo que se compone y las candidatas;
  quien lo usa las pinta.
- **Teclas especiales**: cada una da la `Accion` que diga `especiales`; la
  cumplen [sistema](sistema.md) y [escritorio](escritorio.md). La tecla Copilot es logotipo + mayúsculas + F23.
- **Reasignar**, pegajosas, lentas, de rebote y repetición propia (solo si
  difiere de 500 ms y 30 por segundo, que es la de los servicios de entrada).
  Lentas y repetición piden que quien lo usa llame a `vencer` en
  `proximo_plazo()`.
- Los modificadores salen de cada aviso: perder avisos no deja nada pegado.
- Con ctrl, alt o la tecla del logotipo no se compone. Las soltadas llegan con
  `presionada: false`.
- Los métodos entregan el texto como teclas de `codigo` 0.
- `xkb::mapa` da el mapa de XKB de la misma distribución, para Linux.

## Se toca libremente
Las tablas de `tablas.rs` y las listas de `especiales.rs` y `opciones.rs`.
`datos/teclado.dat` no se edita a mano: lo arma `herramientas/convertir-teclados`.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- Quien usa distribuciones de datos o métodos llama a `cargar` antes; el
  programa nuevo que lo haga tiene que estar en la lista de `sistema` que
  recibe el archivo.
- Las tres propias no salen de los datos: quien ya las usa escribe igual que
  antes de que hubiera datos.
- En ellas la alt derecha es AltGr según la distribución (`ingles` no); en las de
  datos, AltGr es el papel que la tabla le dé a la tecla.
- El formato de `teclado.dat` lo escribe el conversor y lo leen `datos.rs` y
  `metodos/diccionario.rs`: se cambian juntos.
- Al pedir contraseñas y nombres de cuenta se usa `sin_metodo(true)`.

## Lo que falta
- Lo del 2026-12-27: sin compilar ni probar; el conversor en Rust no se ha
  ejecutado.
- **Tecla Copilot**: la combinación no está comprobada en un aparato.
- **Programas de Linux** que no usan `text-input` ni XIM: reciben el texto por
  teclas libres del mapa XKB y no ven lo compuesto en su sitio
  ([linux-pantalla](linux-pantalla.md)).
- **CLDR**: no se convierten el formato 3.0 ni los teclados de Android y macOS.
  Las transformaciones de los de Windows son todas de una muerta, una tecla y un
  carácter; el conversor falla ante otra cosa. Una muerta seguida de una tecla
  sin regla escribe solo la tecla.
- **Calculadora, correo, navegador y Copilot**: de fábrica no hacen nada.

## Pruebas
`inicio`, sección `terminal`: símbolos de las tres propias, AltGr, muertas,
bloqueos, teclado numérico, atajos, resincronizado y una muestra de Dvorak y
ruso. Los métodos, los filtros y las teclas especiales no tienen prueba.
