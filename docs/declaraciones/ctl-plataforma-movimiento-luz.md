---
id: ctl-plataforma-movimiento-luz
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/movimiento-luz
depende_de: [controlador, plataforma]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-movimiento-luz

Acelerómetros, giróscopos, magnetómetros y sensores de luz ambiente y proximidad. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- KXCJK/KXTJ, BMI120/160, MPU/ICM, LSM6DS, LIS3DH/LIS2DH12: ejes.
- CM32181, LTR301/303/329/501/559, AL3010, AL3320A, TSL2583, VCNL4000/4010/4020 y ACPI0008: luz.
- LTR501/559 y VCNL40x0: proximidad; solo dicen si hay algo cerca (la décima parte del fondo).
- AK8963, AK8975, AK09911 y AK09912: campo magnético, con el ajuste de fábrica.
- Se apagan al suspender o soltar.

## Se toca libremente
Textos.

## No tocar sin revisar
La comprobación del identificador antes de escribir nada.

## Dónde tener más cuidado
Las escalas son fijas y distintas por chip.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- El concentrador de sensores por HID (casi todos los portátiles y tabletas): el catálogo elige el
  módulo por fabricante y producto o por clase de interfaz, y este aparato solo se reconoce por el
  uso de sus colecciones HID (página 0x20). Hace falta que el catálogo pueda elegir por ese uso.
- AK09916 y AK09918, VCNL4040/4200, y la matriz de montaje: los ejes salen como los da el chip.
- Proximidad en milímetros y umbral elegible.
- Sucesos por interrupción: solo se lee cuando se pide (salvo el aviso de ACPI0008).
