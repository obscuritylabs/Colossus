package colossus

import (
	"context"
	"crypto/tls"
	"net"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	v1alpha1 "github.com/obscuritylabs/colossus/sdk/go/gen/colossus/api/v1alpha1"
	"google.golang.org/grpc"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials"
	"google.golang.org/grpc/metadata"
	"google.golang.org/grpc/status"
	"google.golang.org/protobuf/proto"
)

const expectedTestInstanceID = "00000000-0000-4000-8000-000000000001"

type connectorSystemService struct {
	v1alpha1.UnimplementedSystemServiceServer
	authenticatedCalls *atomic.Int32
	advertisesCodeMode *atomic.Bool
}

type connectorAgentService struct {
	v1alpha1.UnimplementedAgentRunServiceServer
	response       *v1alpha1.GetRunResponse
	legacyCreates  atomic.Int32
	acceptExplicit atomic.Bool
	lastRun        atomic.Pointer[v1alpha1.Run]
}

func (service *connectorAgentService) CreateRunWithToolInterface(_ context.Context, request *v1alpha1.CreateRunWithToolInterfaceRequest) (*v1alpha1.CreateRunWithToolInterfaceResponse, error) {
	if !service.acceptExplicit.Load() {
		return nil, status.Error(codes.Unimplemented, "explicit create unavailable")
	}
	run := &v1alpha1.Run{RunId: "explicit-run", ToolInterface: request.GetRequest().ToolInterface}
	service.lastRun.Store(run)
	return &v1alpha1.CreateRunWithToolInterfaceResponse{Run: run}, nil
}

func (service *connectorAgentService) CreateRun(context.Context, *v1alpha1.CreateRunRequest) (*v1alpha1.CreateRunResponse, error) {
	service.legacyCreates.Add(1)
	return &v1alpha1.CreateRunResponse{}, nil
}

func (service *connectorAgentService) GetRun(ctx context.Context, request *v1alpha1.GetRunRequest) (*v1alpha1.GetRunResponse, error) {
	requestMetadata, ok := metadata.FromIncomingContext(ctx)
	if !ok || len(requestMetadata.Get("authorization")) != 1 || requestMetadata.Get("authorization")[0] != "Bearer connector-test-token" {
		return nil, status.Error(codes.Unauthenticated, "invalid bearer credential")
	}
	if run := service.lastRun.Load(); run != nil && run.RunId == request.GetRunId() {
		return &v1alpha1.GetRunResponse{Run: run}, nil
	}
	return service.response, nil
}

func (service *connectorSystemService) GetServerInfo(
	ctx context.Context,
	_ *v1alpha1.GetServerInfoRequest,
) (*v1alpha1.GetServerInfoResponse, error) {
	requestMetadata, ok := metadata.FromIncomingContext(ctx)
	if !ok {
		return nil, status.Error(codes.Unauthenticated, "missing request metadata")
	}
	authorization := requestMetadata.Get("authorization")
	if len(authorization) != 1 || authorization[0] != "Bearer connector-test-token" {
		return nil, status.Error(codes.Unauthenticated, "invalid bearer credential")
	}
	service.authenticatedCalls.Add(1)
	info := compatibleServerInfo()
	if service.advertisesCodeMode.Load() {
		info.Capabilities = []*v1alpha1.Capability{{Name: "tools.code_mode.v1", Enabled: true}}
	}
	return &v1alpha1.GetServerInfoResponse{
		ServerInfo: info,
	}, nil
}

func compatibleServerInfo() *v1alpha1.ServerInfo {
	return &v1alpha1.ServerInfo{
		InstanceId:     expectedTestInstanceID,
		ApiPackages:    []string{apiPackage},
		DeploymentMode: v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON,
	}
}

func TestAuthenticatedServerInfoBindsIdentityAPIAndDeployment(t *testing.T) {
	t.Parallel()
	if err := validateServerInfo(
		compatibleServerInfo(),
		expectedTestInstanceID,
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON,
	); err != nil {
		t.Fatal(err)
	}

	for name, mutate := range map[string]func(*v1alpha1.ServerInfo){
		"instance": func(info *v1alpha1.ServerInfo) {
			info.InstanceId = "00000000-0000-4000-8000-000000000002"
		},
		"api": func(info *v1alpha1.ServerInfo) {
			info.ApiPackages = []string{"colossus.api.v2"}
		},
		"deployment": func(info *v1alpha1.ServerInfo) {
			info.DeploymentMode = v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SIDECAR
		},
	} {
		t.Run(name, func(t *testing.T) {
			info := compatibleServerInfo()
			mutate(info)
			if err := validateServerInfo(
				info,
				expectedTestInstanceID,
				v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON,
			); err == nil {
				t.Fatal("expected incompatible live identity")
			}
		})
	}
}

func TestGRPCConnectorRejectsEmbeddedOrUnspecifiedExpectation(t *testing.T) {
	t.Parallel()
	for _, mode := range []v1alpha1.DeploymentMode{
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_UNSPECIFIED,
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_EMBEDDED,
	} {
		if err := validateServerInfo(
			compatibleServerInfo(),
			expectedTestInstanceID,
			mode,
		); err == nil {
			t.Fatalf("expected deployment mode %v to fail", mode)
		}
	}
}

func TestConnectorVerifiesPinnedTLSBearerAndLiveIdentity(t *testing.T) {
	certificatePEM, err := os.ReadFile(filepath.Join("..", "testdata", "connector-cert.pem"))
	if err != nil {
		t.Fatal(err)
	}
	privateKeyPEM, err := os.ReadFile(filepath.Join("..", "testdata", "connector-key.pem"))
	if err != nil {
		t.Fatal(err)
	}
	serverCertificate, err := tls.X509KeyPair(certificatePEM, privateKeyPEM)
	if err != nil {
		t.Fatal(err)
	}
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	authenticatedCalls := &atomic.Int32{}
	advertisesCodeMode := &atomic.Bool{}
	server := grpc.NewServer(grpc.Creds(credentials.NewTLS(&tls.Config{
		Certificates: []tls.Certificate{serverCertificate},
		MinVersion:   tls.VersionTLS13,
	})))
	v1alpha1.RegisterSystemServiceServer(server, &connectorSystemService{
		authenticatedCalls: authenticatedCalls, advertisesCodeMode: advertisesCodeMode,
	})
	largeApproval := &v1alpha1.GetRunResponse{PendingInteractions: []*v1alpha1.Interaction{{
		Content: &v1alpha1.Interaction_Approval{Approval: &v1alpha1.ApprovalInteraction{
			CommandContext: &v1alpha1.CommandApprovalContext{
				Justification: "A", Executable: "e", WorkingDirectory: "w", Redacted: true,
				Arguments: []string{strings.Repeat("x", 4*1024*1024-7), "TAIL"},
			},
		}},
	}}}
	if proto.Size(largeApproval) <= 4*1024*1024 {
		t.Fatal("fixture must exceed the old transport limit after adding its envelope")
	}
	agentService := &connectorAgentService{response: largeApproval}
	v1alpha1.RegisterAgentRunServiceServer(server, agentService)
	go func() {
		_ = server.Serve(listener)
	}()
	t.Cleanup(server.Stop)

	pin, err := CertificateSHA256(certificatePEM)
	if err != nil {
		t.Fatal(err)
	}
	descriptor := EndpointDescriptor{
		SchemaVersion:     1,
		APIVersion:        apiPackage,
		InstanceID:        expectedTestInstanceID,
		Endpoint:          "https://" + listener.Addr().String(),
		PID:               1,
		CertificateSHA256: pin,
	}
	credential, err := NewStaticBearerCredential("connector-test-token")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	connection, err := Dial(
		ctx,
		descriptor,
		certificatePEM,
		expectedTestInstanceID,
		pin,
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON,
		credential,
	)
	if err != nil {
		t.Fatal(err)
	}
	if got := authenticatedCalls.Load(); got != 1 {
		t.Fatalf("authenticated GetServerInfo calls = %d, want 1", got)
	}
	received, err := v1alpha1.NewAgentRunServiceClient(connection).GetRun(ctx, &v1alpha1.GetRunRequest{RunId: "run-1"})
	if err != nil {
		t.Fatal(err)
	}
	if !proto.Equal(received, largeApproval) {
		t.Fatal("maximum command context changed in transport")
	}
	selected := "hybrid"
	_, err = v1alpha1.NewAgentRunServiceClient(connection).CreateRun(ctx, &v1alpha1.CreateRunRequest{ToolInterface: &selected})
	if status.Code(err) != codes.FailedPrecondition {
		t.Fatalf("expected local capability rejection before CreateRun, got %v", err)
	}
	agentService.acceptExplicit.Store(true)
	direct := "direct"
	recovered, err := v1alpha1.NewAgentRunServiceClient(connection).CreateRun(ctx, &v1alpha1.CreateRunRequest{ToolInterface: &direct})
	if err != nil || recovered.GetRun().GetToolInterface() != direct {
		t.Fatalf("direct recovery without evaluator: %v", err)
	}
	agentService.acceptExplicit.Store(false)
	if err := connection.Close(); err != nil {
		t.Fatal(err)
	}

	advertisesCodeMode.Store(true)
	capable, err := Dial(ctx, descriptor, certificatePEM, expectedTestInstanceID, pin,
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON, credential)
	if err != nil {
		t.Fatal(err)
	}
	defer capable.Close()
	runs := v1alpha1.NewAgentRunServiceClient(capable)
	for _, selection := range []string{"direct", "hybrid", "code_only"} {
		_, err := runs.CreateRun(ctx, &v1alpha1.CreateRunRequest{ToolInterface: &selection})
		if status.Code(err) != codes.Unimplemented || agentService.legacyCreates.Load() != 0 {
			t.Fatalf("downgraded target accepted or replayed explicit create: %v, %d legacy calls", err, agentService.legacyCreates.Load())
		}
	}
	agentService.acceptExplicit.Store(true)
	for _, selection := range []string{"direct", "hybrid", "code_only"} {
		created, err := runs.CreateRun(ctx, &v1alpha1.CreateRunRequest{ToolInterface: &selection})
		if err != nil || created.GetRun().GetToolInterface() != selection {
			t.Fatalf("explicit create for %s: %v", selection, err)
		}
		read, err := runs.GetRun(ctx, &v1alpha1.GetRunRequest{RunId: created.Run.RunId})
		if err != nil || read.GetRun().GetToolInterface() != selection || agentService.legacyCreates.Load() != 0 {
			t.Fatalf("explicit readback for %s: %v", selection, err)
		}
	}
	if _, err := runs.CreateRun(ctx, &v1alpha1.CreateRunRequest{}); err != nil || agentService.legacyCreates.Load() != 1 {
		t.Fatalf("legacy omission failed: %v, %d calls", err, agentService.legacyCreates.Load())
	}

	wrongLeafPEM, err := os.ReadFile(filepath.Join("..", "testdata", "leaf.pem"))
	if err != nil {
		t.Fatal(err)
	}
	wrongPin, err := CertificateSHA256(wrongLeafPEM)
	if err != nil {
		t.Fatal(err)
	}
	wrongDescriptor := descriptor
	wrongDescriptor.CertificateSHA256 = wrongPin
	wrongCredential, err := NewStaticBearerCredential("wrong-leaf-token-1")
	if err != nil {
		t.Fatal(err)
	}
	wrongContext, wrongCancel := context.WithTimeout(context.Background(), time.Second)
	defer wrongCancel()
	if connection, err := Dial(
		wrongContext,
		wrongDescriptor,
		wrongLeafPEM,
		expectedTestInstanceID,
		wrongPin,
		v1alpha1.DeploymentMode_DEPLOYMENT_MODE_SHARED_DAEMON,
		wrongCredential,
	); err == nil {
		_ = connection.Close()
		t.Fatal("expected connector to reject an unrelated trusted leaf")
	}
	if got := authenticatedCalls.Load(); got != 2 {
		t.Fatalf("authenticated calls after wrong-leaf attempt = %d, want 2", got)
	}
}
