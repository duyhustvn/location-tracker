import 'dart:convert';
import 'dart:io';

import '../models/tracker_models.dart';

class ApiResult {
  final bool ok;
  final int? statusCode;
  final String message;

  const ApiResult({
    required this.ok,
    this.statusCode,
    required this.message,
  });
}

/// Strictly HTTPS-only API client supporting custom Private Root CA PEM certificates
/// (for IP-SAN TLS servers) without ever disabling SSL/TLS verification.
class HttpsApiClient {
  static HttpClient _buildSecureHttpClient(String customCaPem) {
    final context = SecurityContext(withTrustedRoots: true);
    final trimmed = customCaPem.trim();
    if (trimmed.isNotEmpty) {
      context.setTrustedCertificatesBytes(utf8.encode(trimmed));
    }

    final client = HttpClient(context: context);
    client.connectionTimeout = const Duration(seconds: 12);
    client.idleTimeout = const Duration(seconds: 15);
    // Note: badCertificateCallback is intentionally NOT overridden to return true.
    // TLS certificate validation remains strictly enforced at all times.
    return client;
  }

  static Future<ApiResult> testHealth(TrackerConfig config) async {
    final validationErr = config.validate();
    if (validationErr != null) {
      return ApiResult(ok: false, message: validationErr);
    }

    HttpClient? client;
    try {
      final uri = config.buildHttpsUri('/api/v1/health');
      if (uri.scheme != 'https') {
        return const ApiResult(
          ok: false,
          message: 'Chỉ hỗ trợ giao thức HTTPS.',
        );
      }

      client = _buildSecureHttpClient(config.customCaPem);
      final req = await client.getUrl(uri);
      req.headers.set(HttpHeaders.acceptHeader, 'application/json');

      final resp = await req.close().timeout(const Duration(seconds: 12));
      final body = await resp.transform(utf8.decoder).join();

      if (resp.statusCode >= 200 && resp.statusCode < 300) {
        return ApiResult(
          ok: true,
          statusCode: resp.statusCode,
          message: 'Kết nối HTTPS thành công: $body',
        );
      }
      return ApiResult(
        ok: false,
        statusCode: resp.statusCode,
        message: 'Server trả về HTTP ${resp.statusCode}: $body',
      );
    } on HandshakeException catch (e) {
      return ApiResult(
        ok: false,
        message:
            'Lỗi xác thực chứng chỉ TLS/SSL: ${e.message}. Hãy import file ca.pem của server!',
      );
    } on SocketException catch (e) {
      return ApiResult(
        ok: false,
        message: 'Không thể kết nối mạng tới server: ${e.message}',
      );
    } catch (e) {
      return ApiResult(ok: false, message: 'Lỗi kết nối: $e');
    } finally {
      client?.close(force: true);
    }
  }

  /// Sends a gzip-compressed batch of LocationPoints over HTTPS.
  static Future<ApiResult> sendBatch(
    TrackerConfig config,
    List<LocationPoint> points,
  ) async {
    if (points.isEmpty) {
      return const ApiResult(ok: true, statusCode: 200, message: 'No points');
    }

    final validationErr = config.validate();
    if (validationErr != null) {
      return ApiResult(ok: false, message: validationErr);
    }

    HttpClient? client;
    try {
      final uri = config.buildHttpsUri('/api/v1/locations/batch');
      if (uri.scheme != 'https') {
        return const ApiResult(
          ok: false,
          message: 'Cleartext HTTP bị chặn hoàn toàn.',
        );
      }

      final jsonStr = LocationPoint.encodeBatchPayload(config, points);
      final compressed = gzip.encode(utf8.encode(jsonStr));

      client = _buildSecureHttpClient(config.customCaPem);
      final req = await client.postUrl(uri);
      req.headers.set(HttpHeaders.contentTypeHeader, 'application/json');
      req.headers.set(HttpHeaders.contentEncodingHeader, 'gzip');
      req.headers.set(HttpHeaders.acceptHeader, 'application/json');
      if (config.apiToken.trim().isNotEmpty) {
        req.headers.set(
          HttpHeaders.authorizationHeader,
          'Bearer ${config.apiToken.trim()}',
        );
      }
      req.add(compressed);

      final resp = await req.close().timeout(const Duration(seconds: 15));
      final body = await resp.transform(utf8.decoder).join();

      if (resp.statusCode >= 200 && resp.statusCode < 300) {
        return ApiResult(
          ok: true,
          statusCode: resp.statusCode,
          message: 'Đã gửi ${points.length} điểm (HTTPS ${resp.statusCode})',
        );
      }
      return ApiResult(
        ok: false,
        statusCode: resp.statusCode,
        message: 'Server từ chối (HTTP ${resp.statusCode}): $body',
      );
    } on HandshakeException catch (e) {
      return ApiResult(
        ok: false,
        message: 'Lỗi TLS/SSL: ${e.message}',
      );
    } on SocketException catch (e) {
      return ApiResult(
        ok: false,
        message: 'Mất kết nối mạng: ${e.message}',
      );
    } catch (e) {
      return ApiResult(ok: false, message: 'Lỗi gửi dữ liệu: $e');
    } finally {
      client?.close(force: true);
    }
  }
}
