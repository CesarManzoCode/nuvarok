---
id: sensores-camara
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/sensores-camara
depende_de: [controlador, camara, buses, controladores-i2c]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores-comun/sensores-camara/src/catalogo.rs#MODELOS
    huella: ""
    motivo: "Registros, modos y relojes de cada sensor, cotejados con su fuente."
  - ruta: usuario/controladores-comun/sensores-camara/src/tablas
    huella: ""
    motivo: "Secuencias del fabricante: un valor cambiado deja el sensor sin imagen."
---

# sensores-camara

Biblioteca de los sensores de imagen por I²C que usan los portátiles con el receptor CSI-2
dentro del procesador. Implementa `Sensor` de la familia `camara`.
Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Modelos: OV01A10, OV01A1B, OV02C10, OV02E10, OV08D10, OV08X40, OV13858, OV2680, OV2740,
  OV5670, OV5675, OV5693, OV7251, OV8865, OV9734, HI556, IMX208, IMX258, IMX319 e IMX355,
  todos a 10 bits.
- Lo que un modelo pide distinto (`Propio`: reinicio propio, registro por registro, cuadro
  como líneas en blanco, exposición escalada) va en sus datos, no en el programa.
- Comprueba la identidad del sensor al encenderlo; reinicia y escribe las tablas del modo;
  exposición en unidades de 100 µs y ganancia en 256 = ×1, con el sensor quieto o andando.
- No da energía ni reloj: eso es de la `EnergiaSensor` de la placa, antes de `encender`.
- Motores de enfoque de Dongwoon (`motor`): DW9714, DW9719 y DW9761, posiciones de 0 a 1023,
  con bajada escalonada al apagar.

## Se toca libremente
Los textos de `describir` y de los fallos.

## No tocar sin revisar
- `catalogo.rs#MODELOS` y `tablas/`: datos de cada sensor.

## Dónde tener más cuidado
- Todas las tablas suponen un reloj de 19,2 MHz; con otro se rechaza el sensor.
- Cada modo vale para su número de carriles; otro número se rechaza.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con estos sensores.

## Lo que falta
- Ganancia analógica en HI556, IMX208 e IMX319: su escala no está documentada en las
  fuentes; se usa la digital del sensor (en el IMX208, solo potencias de dos).
- OV2680: la escala absoluta de su ganancia no está documentada; ×1 es la de fábrica y
  desde ahí sube lineal hasta unas cuatro veces.
- HI846 y GC08A3: las fuentes solo los describen para Device Tree; no tienen identificador
  de ACPI conocido, así que en un PC no habría cómo reconocerlos, y el HI846 pide además un
  reloj de 25 MHz que `INT3472` no da.
- OV08X40 a resolución entera (pide un relleno de registros en ráfaga) y con 2 carriles.
- Motores de enfoque de los demás tipos de `SSDB` (AD5823, AD5816, DW9718, DW9806B, WV517S,
  LC898122XA, LC898212AXB): sin fuente; queda el foco de fábrica.
- Espejos, patrones de prueba, ganancia digital y la memoria OTP del módulo.
